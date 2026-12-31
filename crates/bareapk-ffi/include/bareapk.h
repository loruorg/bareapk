/*
 * BareAPK: run and automate Android apps without an emulator. https://bareapk.com
 *
 * Text is UTF-8 and ends with a zero byte. Every function may be called from every thread. A function that can fail
 * returns NULL or false, and bareapk_error() then tells this thread why.
 */
#ifndef BAREAPK_H
#define BAREAPK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* A running app. */
typedef struct bareapk_app bareapk_app;

/* Bytes that belong to the caller. Give them back with bareapk_bytes_free(). */
typedef struct bareapk_bytes {
    uint8_t *data;
    size_t length;
} bareapk_bytes;

/* A picture of the screen: RGBA, premultiplied, rows without gaps. */
typedef struct bareapk_frame {
    uint32_t width;
    uint32_t height;
    /* Grows with each new picture. */
    uint64_t sequence;
    bareapk_bytes pixels;
} bareapk_frame;

/* Version of the library, such as "0.1.0". It is never freed. */
const char *bareapk_version(void);

/*
 * The last failure of this thread as JSON: {"kind": "timeout", "message": "..."}. It is valid until the next call of a
 * bareapk function on this thread. It is never freed.
 */
const char *bareapk_error(void);

/*
 * Starts an app and returns when it answers.
 *
 * `options` is a JSON object. "apk" is required. "profile", "width", "height", "density", "locale", "time_zone", "dark",
 * "proxy", "offline", "activity", "window" and "splits" are optional, and bareapk_actions() has the others. "program", "data"
 * and "image" say where the `bareapk` program, the data folder and the platform folder are.
 */
bareapk_app *bareapk_start(const char *options);

/*
 * Does an action, such as "tap" with {"selector": "text=Save"}. `arguments` is a JSON object or NULL.
 * bareapk_actions() lists them. Returns the result as JSON. Free it with bareapk_text_free().
 */
char *bareapk_act(bareapk_app *app, const char *action, const char *arguments);

/* The present picture as a PNG file. */
bool bareapk_screenshot(bareapk_app *app, bareapk_bytes *png);

/*
 * The icon of the app as a PNG file, `size` pixels wide and high. `shortcut` is the ID of a shortcut whose icon you want, or
 * NULL.
 */
bool bareapk_icon(bareapk_app *app, uint32_t size, const char *shortcut, bareapk_bytes *png);

/*
 * The last picture that the app drew, when its number differs from `after`. It asks the app nothing, so it is fast enough
 * for a live view. Returns false without a failure when there is no newer picture.
 */
bool bareapk_frame_read(bareapk_app *app, uint64_t after, bareapk_frame *frame);

/*
 * Waits for the next event and returns it as JSON, such as {"event": "activity", "name": "..."}. Returns NULL when none
 * comes in this time or the app has ended. Free it with bareapk_text_free().
 */
char *bareapk_event(bareapk_app *app, uint32_t timeout_ms);

/* Whether the app still runs. */
bool bareapk_running(bareapk_app *app);

/* Lets the app save its state and ends it. The handle stays valid. */
bool bareapk_stop(bareapk_app *app);

/* Ends the app when it still runs, and frees the handle. */
void bareapk_app_free(bareapk_app *app);

/*
 * Does something that needs no app: "inspect", "platform", "license", "setup", "cancel_setup" or "forget". `arguments` is a
 * JSON object or NULL. bareapk_actions() lists the methods. Returns the result as JSON. Free it with bareapk_text_free().
 *
 * `options` is a JSON object with "program", "data" and "image", as for bareapk_start(), or NULL.
 *
 * "setup" takes minutes and calls `on_event` on this thread with its steps, such as {"event": "download", "done": 1, "total": 2}.
 * The text is valid until the function returns. When it returns false, the setup is cancelled. `on_event` can be NULL. `data` is
 * for your own use.
 */
char *bareapk_call(const char *options, const char *method, const char *arguments,
                   bool (*on_event)(const char *event, void *data), void *data);

/* All actions and methods with the JSON schemas of their arguments, as JSON. Free it with bareapk_text_free(). */
char *bareapk_actions(void);

void bareapk_text_free(char *text);
void bareapk_bytes_free(bareapk_bytes bytes);

#ifdef __cplusplus
}
#endif

#endif
