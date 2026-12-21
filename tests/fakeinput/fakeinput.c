/* Drives KWin's org_kde_kwin_fake_input for tests on the headless KWin.
 * Usage: fakeinput <cmd>...  where cmd is
 *   move X Y | down | up | key CODE | sleep MS
 * (absolute coordinates; button is the left button). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "fake-input-client.h"

static struct org_kde_kwin_fake_input *fi;
static void reg(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t v) {
    if (!strcmp(iface, "org_kde_kwin_fake_input"))
        fi = wl_registry_bind(r, name, &org_kde_kwin_fake_input_interface, v < 4 ? v : 4);
}
static void rem(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = {reg, rem};

int main(int argc, char **argv) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "no display\n"); return 1; }
    struct wl_registry *r = wl_display_get_registry(dpy);
    wl_registry_add_listener(r, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!fi) { fprintf(stderr, "no fake input\n"); return 1; }
    org_kde_kwin_fake_input_authenticate(fi, "cmux-linux tests", "drag and drop");
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "move") && i + 2 < argc) {
            org_kde_kwin_fake_input_pointer_motion_absolute(fi, wl_fixed_from_double(atof(argv[i+1])), wl_fixed_from_double(atof(argv[i+2])));
            i += 2;
        } else if (!strcmp(argv[i], "down")) {
            org_kde_kwin_fake_input_button(fi, 0x110, 1);
        } else if (!strcmp(argv[i], "up")) {
            org_kde_kwin_fake_input_button(fi, 0x110, 0);
        } else if (!strcmp(argv[i], "key") && i + 1 < argc) {
            int c = atoi(argv[++i]);
            org_kde_kwin_fake_input_keyboard_key(fi, c, 1);
            wl_display_roundtrip(dpy);
            org_kde_kwin_fake_input_keyboard_key(fi, c, 0);
        } else if (!strcmp(argv[i], "sleep") && i + 1 < argc) {
            wl_display_roundtrip(dpy);
            usleep(atoi(argv[++i]) * 1000);
        }
        wl_display_roundtrip(dpy);
    }
    wl_display_disconnect(dpy);
    return 0;
}
