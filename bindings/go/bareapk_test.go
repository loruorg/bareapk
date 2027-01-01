package bareapk

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"testing"
	"time"
)

// The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.
func programs(folder string) *Options {
	suffix := ""
	if runtime.GOOS == "windows" {
		suffix = ".exe"
	}
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = filepath.Join("..", "..", "target")
	}
	target = filepath.Join(target, "debug")
	return &Options{
		Program:   filepath.Join(target, "bareapk"+suffix),
		Data:      folder,
		Image:     folder,
		Arguments: []string{"--session-program", filepath.Join(target, "bareapk-test-session"+suffix)},
	}
}

func start(t *testing.T) (context.Context, *App) {
	t.Helper()
	folder := t.TempDir()
	apk := filepath.Join(folder, "test.apk")
	if err := os.WriteFile(apk, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	opened, err := Open(programs(folder))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := opened.Close(); err != nil {
			t.Error(err)
		}
	})
	app, err := opened.Start(context.Background(), StartOptions{Apk: apk, Width: Ptr(720), Height: Ptr(1280)})
	if err != nil {
		t.Fatal(err)
	}
	return context.Background(), app
}

func TestWhatNeedsNoApp(t *testing.T) {
	ctx, app := start(t)
	runtime := app.runtime
	status, err := runtime.Platform(ctx, &PlatformOptions{Abi: "x86_64"})
	must(t, err)
	if status.Installed || status.Reason != "missing" {
		t.Fatal(status)
	}
	cancelled, err := runtime.CancelSetup(ctx)
	must(t, err)
	forgotten, err := runtime.Forget(ctx, "/no/such.apk")
	must(t, err)
	if cancelled || forgotten {
		t.Fatal("there is no setup and no app")
	}
	_, inspected := runtime.Inspect(ctx, "/no/such.apk", &InspectOptions{IconSize: Ptr(48)})
	_, refused := runtime.Setup(ctx, false, nil, nil)
	for _, err := range []error{inspected, refused} {
		var failure *Error
		if !errors.As(err, &failure) || failure.Kind != "invalid_request" {
			t.Fatal(err)
		}
	}
}

func TestEventsOfASetup(t *testing.T) {
	// A platform without files is enough for a setup that finds nothing to do.
	data := t.TempDir()
	place := filepath.Join(data, "platforms", "android-34")
	must(t, os.MkdirAll(place, 0o700))
	info := `{"version": 1, "rules": 1000, "api": 34, "release": "14", "abis": ["arm64-v8a"]}`
	must(t, os.WriteFile(filepath.Join(place, "image.json"), []byte(info), 0o600))
	// On a Mac, a setup also looks for Vulkan.
	must(t, os.MkdirAll(filepath.Join(data, "vulkan"), 0o700))
	must(t, os.WriteFile(filepath.Join(data, "vulkan", "libMoltenVK.dylib"), nil, 0o600))
	options := programs(data)
	options.Image = ""
	runtime, err := Open(options)
	must(t, err)
	defer runtime.Close()
	var kinds []string
	status, err := runtime.Setup(context.Background(), true, &SetupOptions{Browser: Ptr(false)}, func(event SetupEvent) {
		kinds = append(kinds, event.Kind)
		// The callback can use the runtime.
		now, err := runtime.Platform(context.Background(), nil)
		if err != nil || !now.Installed {
			t.Error(now, err)
		}
	})
	must(t, err)
	if !slices.Equal(kinds, []string{"prepare", "finished"}) || !status.Installed || status.API != 34 || *status.DownloadSize != 0 {
		t.Fatal(kinds, status)
	}
}

func must(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func TestInputAndViews(t *testing.T) {
	ctx, app := start(t)
	must(t, app.Tap(ctx, "id=count", nil))
	must(t, app.TapAt(ctx, 100, 400))
	view, err := app.WaitFor(ctx, "class=Button", nil)
	must(t, err)
	if view.Text != "Taps: 2" {
		t.Fatal(view.Text)
	}
	must(t, app.TypeText(ctx, "guava", &TypeTextOptions{Selector: "id=field"}))
	views, err := app.Find(ctx, "id=field")
	must(t, err)
	if views[0].Text != "guava" {
		t.Fatal(views)
	}
	must(t, app.Swipe(ctx, Point{10, 10}, Point{10, 200}, &SwipeOptions{DurationMs: Ptr(20)}))
}

func TestTheRest(t *testing.T) {
	ctx, app := start(t)
	png, err := app.Screenshot(ctx)
	must(t, err)
	if !bytes.HasPrefix(png, []byte("\x89PNG")) {
		t.Fatal("not a PNG")
	}
	icon, err := app.Icon(ctx, &IconOptions{Size: Ptr(64), Shortcut: "new"})
	must(t, err)
	// The last byte of the width in the header of the file.
	if !bytes.HasPrefix(icon, []byte("\x89PNG")) || icon[19] != 32 {
		t.Fatal("not the icon of the shortcut")
	}
	info, err := app.Info(ctx)
	must(t, err)
	if info.Package != "com.bareapk.test" || info.APILevel != 34 {
		t.Fatal(info)
	}
	must(t, app.SetClipboard(ctx, "copied"))
	text, err := app.GetClipboard(ctx)
	must(t, err)
	if text != "copied" {
		t.Fatal(text)
	}
}

func TestEventsAndErrors(t *testing.T) {
	ctx, app := start(t)
	_, err := app.WaitFor(ctx, "text=Nothing", &WaitForOptions{TimeoutMs: Ptr(50)})
	var failure *Error
	if !errors.As(err, &failure) || failure.Kind != "timeout" {
		t.Fatal(err)
	}
	must(t, app.Stop(ctx))
	var kinds []string
	for {
		event, err := app.NextEvent(ctx)
		if errors.Is(err, io.EOF) {
			break
		}
		must(t, err)
		kinds = append(kinds, event.Kind)
	}
	if len(kinds) != 5 || kinds[0] != "started" || kinds[4] != "ended" {
		t.Fatal(kinds)
	}
}

func TestAProgramThatDiesLeavesNoProcess(t *testing.T) {
	opened, err := Open(programs(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	if err := opened.command.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	select {
	case <-opened.done:
	case <-time.After(20 * time.Second):
		t.Fatal("nobody has waited for the program")
	}
	if opened.command.ProcessState == nil {
		t.Fatal("the program is still in the list of processes")
	}
	if opened.Close() == nil {
		t.Fatal("Close does not tell that the program was killed")
	}
}
