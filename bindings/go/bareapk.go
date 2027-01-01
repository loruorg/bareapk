// Package bareapk runs and automates Android apps on macOS, Windows and Linux without an emulator.
//
// It needs the bareapk program. See https://bareapk.com/docs.
package bareapk

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
)

// Error is a request that failed. Kind is for programs: not_found, timeout, ended and others.
type Error struct {
	Kind    string `json:"kind"`
	Message string `json:"message"`
}

func (e *Error) Error() string { return e.Message }

var errEnded = &Error{Kind: "ended", Message: "the bareapk program has ended"}

// Options say how to run the bareapk program. The zero value uses the one on the PATH.
type Options struct {
	// Program is the path of the bareapk program.
	Program string
	// Data is the folder for profiles and platform files, in place of the one of the user.
	Data string
	// Image is a platform folder, in place of an installed one.
	Image string
	// Arguments are more arguments for the program.
	Arguments []string
}

// Runtime starts apps. Close stops all of them.
type Runtime struct {
	command *exec.Cmd
	input   io.WriteCloser
	done    chan struct{}
	// exit is how the program has ended. It is there when done is closed.
	exit error

	mu      sync.Mutex
	last    uint64
	waiting map[uint64]*queue
	apps    map[string]*stream
	closed  bool
}

type message struct {
	ID     uint64          `json:"id"`
	Result json.RawMessage `json:"result"`
	Error  *Error          `json:"error"`
	App    string          `json:"app"`
	// Request is the number of a request that takes long. The message has an event of it.
	Request uint64          `json:"request"`
	Event   json.RawMessage `json:"event"`
}

// queue keeps the messages for a request until its caller takes them, so that a slow caller does not hold back the others.
type queue struct {
	mu       sync.Mutex
	messages []message
	more     chan struct{}
}

func (q *queue) put(received message) {
	q.mu.Lock()
	defer q.mu.Unlock()
	q.messages = append(q.messages, received)
	select {
	case q.more <- struct{}{}:
	default:
	}
}

func (q *queue) next(ctx context.Context) (message, error) {
	for {
		q.mu.Lock()
		if len(q.messages) > 0 {
			received := q.messages[0]
			q.messages = q.messages[1:]
			q.mu.Unlock()
			return received, nil
		}
		q.mu.Unlock()
		select {
		case <-ctx.Done():
			return message{}, ctx.Err()
		case <-q.more:
		}
	}
}

// stream keeps the events of an app until somebody reads them.
type stream struct {
	mu     sync.Mutex
	events []Event
	more   chan struct{}
	ended  bool
}

func (s *stream) put(event *Event) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if event != nil {
		s.events = append(s.events, *event)
	}
	s.ended = s.ended || event == nil || event.Kind == "ended"
	select {
	case s.more <- struct{}{}:
	default:
	}
}

// Open starts the bareapk program.
func Open(options *Options) (*Runtime, error) {
	if options == nil {
		options = &Options{}
	}
	program := options.Program
	if program == "" {
		program = "bareapk"
	}
	arguments := append([]string{}, options.Arguments...)
	if options.Data != "" {
		arguments = append(arguments, "--data", options.Data)
	}
	if options.Image != "" {
		arguments = append(arguments, "--image", options.Image)
	}
	command := exec.Command(program, append(arguments, "driver")...)
	command.Stderr = os.Stderr
	input, err := command.StdinPipe()
	if err != nil {
		return nil, err
	}
	output, err := command.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("cannot start bareapk, see https://bareapk.com/docs: %w", err)
	}
	runtime := &Runtime{
		command: command,
		input:   input,
		done:    make(chan struct{}),
		waiting: map[uint64]*queue{},
		apps:    map[string]*stream{},
	}
	go runtime.read(output)
	return runtime, nil
}

func (r *Runtime) stream(app string) *stream {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.apps[app] == nil {
		r.apps[app] = &stream{more: make(chan struct{}, 1), ended: r.closed}
	}
	return r.apps[app]
}

func (r *Runtime) read(output io.Reader) {
	defer close(r.done)
	reader := bufio.NewReader(output)
	for {
		line, err := reader.ReadBytes('\n')
		if err != nil {
			break
		}
		var received message
		if json.Unmarshal(line, &received) != nil {
			continue
		}
		if received.App != "" {
			var event Event
			if json.Unmarshal(received.Event, &event) == nil {
				r.stream(received.App).put(&event)
			}
			continue
		}
		r.mu.Lock()
		waiting := r.waiting[received.Request]
		if received.Request == 0 {
			waiting = r.waiting[received.ID]
			delete(r.waiting, received.ID)
		}
		r.mu.Unlock()
		if waiting != nil {
			waiting.put(received)
		}
	}
	r.mu.Lock()
	r.closed = true
	waiting, apps := r.waiting, r.apps
	r.waiting = map[uint64]*queue{}
	r.mu.Unlock()
	for _, messages := range waiting {
		messages.put(message{Error: errEnded})
	}
	for _, events := range apps {
		events.put(nil)
	}
	// Without this, a program that ends by itself stays in the list of processes until somebody calls Close.
	r.exit = r.command.Wait()
}

func (r *Runtime) ask(ctx context.Context, method string, params any, result any) error {
	return r.follow(ctx, method, params, nil, result)
}

// call does something that needs no app. When ctx ends, a setup ends too.
func (r *Runtime) call(ctx context.Context, method string, arguments map[string]any, options any, onEvent func(SetupEvent), result any) error {
	if err := join(&arguments, options); err != nil {
		return err
	}
	err := r.follow(ctx, method, arguments, onEvent, result)
	if method == "setup" && ctx.Err() != nil {
		_, _ = r.CancelSetup(context.Background())
	}
	return err
}

// follow sends a request, gives its events to onEvent and waits for the answer.
func (r *Runtime) follow(ctx context.Context, method string, params any, onEvent func(SetupEvent), result any) error {
	messages := &queue{more: make(chan struct{}, 1)}
	r.mu.Lock()
	if r.closed {
		r.mu.Unlock()
		return errEnded
	}
	r.last++
	id := r.last
	line, err := json.Marshal(map[string]any{"id": id, "method": method, "params": params})
	if err == nil {
		r.waiting[id] = messages
		_, err = r.input.Write(append(line, '\n'))
	}
	r.mu.Unlock()
	if err != nil {
		return err
	}
	for {
		received, err := messages.next(ctx)
		if err != nil {
			r.mu.Lock()
			delete(r.waiting, id)
			r.mu.Unlock()
			return err
		}
		if received.Request != 0 {
			var event SetupEvent
			if onEvent != nil && json.Unmarshal(received.Event, &event) == nil {
				onEvent(event)
			}
			continue
		}
		if received.Error != nil {
			return received.Error
		}
		if result == nil {
			return nil
		}
		return json.Unmarshal(received.Result, result)
	}
}

// Start starts an app and returns when it answers.
func (r *Runtime) Start(ctx context.Context, options StartOptions) (*App, error) {
	path, err := filepath.Abs(options.Apk)
	if err != nil {
		return nil, err
	}
	options.Apk = path
	var running struct {
		ID string `json:"id"`
	}
	if err := r.ask(ctx, "start", options, &running); err != nil {
		return nil, err
	}
	return &App{runtime: r, ID: running.ID}, nil
}

// Close stops all apps and the program.
func (r *Runtime) Close() error {
	r.input.Close()
	<-r.done
	return r.exit
}

// App is a running app.
type App struct {
	runtime *Runtime
	// ID is the number of the app.
	ID string
}

// join adds the optional arguments to the others. Those without a value stay away.
func join(arguments *map[string]any, options any) error {
	text, err := json.Marshal(options)
	// No options, or a nil pointer in the interface, are "null", which would erase the map.
	if err != nil || string(text) == "null" {
		return err
	}
	return json.Unmarshal(text, arguments)
}

func (app *App) act(ctx context.Context, action string, arguments map[string]any, options any, result any) error {
	if err := join(&arguments, options); err != nil {
		return err
	}
	return app.runtime.ask(ctx, "act", map[string]any{"app": app.ID, "action": action, "arguments": arguments}, result)
}

// NextEvent waits for the next event since the start of the app. It returns io.EOF after the last one.
func (app *App) NextEvent(ctx context.Context) (Event, error) {
	events := app.runtime.stream(app.ID)
	for {
		events.mu.Lock()
		if len(events.events) > 0 {
			event := events.events[0]
			events.events = events.events[1:]
			events.mu.Unlock()
			return event, nil
		}
		ended := events.ended
		events.mu.Unlock()
		if ended {
			return Event{}, io.EOF
		}
		select {
		case <-ctx.Done():
			return Event{}, ctx.Err()
		case <-events.more:
		}
	}
}

// Stop lets the app save its state and ends it.
func (app *App) Stop(ctx context.Context) error {
	return app.runtime.ask(ctx, "stop", map[string]string{"app": app.ID}, nil)
}

// Ptr returns a pointer to a value, for optional arguments.
func Ptr[T any](value T) *T { return &value }
