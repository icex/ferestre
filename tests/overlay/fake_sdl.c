/* One gamepad for tests/overlay_widgets.py: its buttons and axes are whatever
 * the file FERESTRE_TEST_PAD says. Built as libSDL2-2.0.so.0. */
#include <fcntl.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

struct pad {
    uint8_t buttons[32];
    int16_t axes[8];
    int32_t type;
    int32_t present;
    uint32_t polls; /* How often the bar has looked. */
};
static struct pad *pad;

int SDL_InitSubSystem(uint32_t flags)
{
    int file = open(getenv("FERESTRE_TEST_PAD"), O_RDWR);
    (void)flags;
    pad = mmap(0, sizeof *pad, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    close(file);
    return pad == MAP_FAILED ? -1 : 0;
}
void SDL_QuitSubSystem(uint32_t flags) { (void)flags; }
int SDL_SetHint(const char *name, const char *value) { (void)name; (void)value; return 1; }
void SDL_PumpEvents(void) { pad->polls++; }
int SDL_PollEvent(void *event) { (void)event; return 0; }
int SDL_NumJoysticks(void) { return pad->present; }
int SDL_JoystickGetDeviceInstanceID(int index) { return index + 1; }
int SDL_IsGameController(int index) { return index == 0; }
void *SDL_GameControllerOpen(int index) { (void)index; return pad; }
void SDL_GameControllerClose(void *opened) { (void)opened; }
int SDL_GameControllerGetAttached(void *opened) { (void)opened; return pad->present; }
uint8_t SDL_GameControllerGetButton(void *opened, int button) { (void)opened; return pad->buttons[button]; }
int16_t SDL_GameControllerGetAxis(void *opened, int axis) { (void)opened; return pad->axes[axis]; }
int SDL_GameControllerGetType(void *opened) { (void)opened; return pad->type; }
