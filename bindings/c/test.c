/* The C interface against the built-in test app. Arguments: folder with the programs, folder for data, suffix. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "bareapk.h"

#define CHECK(condition)                                                        \
    do {                                                                        \
        if (!(condition)) {                                                     \
            fprintf(stderr, "line %d: %s\n%s\n", __LINE__, #condition, bareapk_error()); \
            exit(1);                                                            \
        }                                                                       \
    } while (0)

static bool contains(char *text, const char *part) {
    bool found = text && strstr(text, part);
    bareapk_text_free(text);
    return found;
}

int main(int count, char **arguments) {
    if (count < 4) return 2;
    char options[4096];
    snprintf(options, sizeof options,
             "{\"apk\": \"%s/test.apk\", \"program\": \"%s/bareapk-test-session%s\", \"data\": \"%s\", \"image\": \"%s\","
             " \"width\": 720, \"height\": 1280}",
             arguments[2], arguments[1], arguments[3], arguments[2], arguments[2]);
    bareapk_app *app = bareapk_start(options);
    CHECK(app);
    CHECK(contains(bareapk_event(app, 1000), "started"));
    CHECK(contains(bareapk_act(app, "tap", "{\"selector\": \"id=count\"}"), "true"));
    CHECK(contains(bareapk_act(app, "find", "{\"selector\": \"class=Button\"}"), "Taps: 1"));

    bareapk_frame frame;
    CHECK(bareapk_frame_read(app, 0, &frame));
    CHECK(frame.width == 720 && frame.pixels.length == 720 * 1280 * 4);
    bareapk_bytes_free(frame.pixels);
    CHECK(!bareapk_frame_read(app, frame.sequence, &frame));

    bareapk_bytes png;
    CHECK(bareapk_screenshot(app, &png) && memcmp(png.data, "\x89PNG", 4) == 0);
    bareapk_bytes_free(png);

    CHECK(bareapk_icon(app, 64, NULL, &png) && memcmp(png.data, "\x89PNG", 4) == 0 && png.data[19] == 64);
    bareapk_bytes_free(png);
    CHECK(bareapk_icon(app, 64, "new", &png) && png.data[19] == 32);
    bareapk_bytes_free(png);

    CHECK(!bareapk_act(app, "no_such_action", NULL) && strstr(bareapk_error(), "not_found"));
    CHECK(!bareapk_start("{") && strstr(bareapk_error(), "invalid_request"));
    CHECK(!bareapk_act(NULL, "tap", NULL));
    CHECK(contains(bareapk_actions(), "long_press"));
    CHECK(bareapk_running(app) && bareapk_stop(app) && !bareapk_running(app));
    bareapk_app_free(app);
    printf("the C interface of BareAPK %s works\n", bareapk_version());
    return 0;
}
