package bareapk

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

// The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.
func start(t *testing.T) (context.Context, *App) {
	t.Helper()
	suffix := ""
	if runtime.GOOS == "windows" {
		suffix = ".exe"
	}
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = filepath.Join("..", "..", "target")
	}
	target = filepath.Join(target, "debug")
	folder := t.TempDir()
	apk := filepath.Join(folder, "test.apk")
	if err := os.WriteFile(apk, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	opened, err := Open(&Options{
		Program:   filepath.Join(target, "bareapk"+suffix),
		Data:      folder,
		Image:     folder,
		Arguments: []string{"--session-program", filepath.Join(target, "bareapk-test-session"+suffix)},
	})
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
