/* One gamepad, or the same one twice, for tests/overlay_widgets.py: its buttons and axes are whatever
 * the file FERESTRE_TEST_PAD says. With `present` at 2 there is a second one
 * that does the same, as with Steam Input. As SDL does not bear a second thread, this one
 * ends the program if it is started twice. Built as libSDL2-2.0.so.0. */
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
static int started;
static char copies[2]; /* Their addresses are the handles. */

int SDL_InitSubSystem(uint32_t flags)
{
    int file = open(getenv("FERESTRE_TEST_PAD"), O_RDWR);
    (void)flags;
    if (__atomic_fetch_add(&started, 1, __ATOMIC_SEQ_CST))
        abort();
    pad = mmap(0, sizeof *pad, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    close(file);
    return pad == MAP_FAILED ? -1 : 0;
}
void SDL_QuitSubSystem(uint32_t flags) { (void)flags; __atomic_fetch_sub(&started, 1, __ATOMIC_SEQ_CST); }
int SDL_SetHint(const char *name, const char *value) { (void)name; (void)value; return 1; }
void SDL_PumpEvents(void) { pad->polls++; }
int SDL_PollEvent(void *event) { (void)event; return 0; }
void SDL_GameControllerUpdate(void) { }
int SDL_NumJoysticks(void) { return pad->present; }
int SDL_JoystickGetDeviceInstanceID(int index) { return index + 1; }
int SDL_IsGameController(int index) { return index < 2; }
void *SDL_GameControllerOpen(int index) { return &copies[index]; }
void SDL_GameControllerClose(void *opened) { (void)opened; }
int SDL_GameControllerGetAttached(void *opened) { (void)opened; return pad->present; }
uint8_t SDL_GameControllerGetButton(void *opened, int button) { (void)opened; return pad->buttons[button]; }
int16_t SDL_GameControllerGetAxis(void *opened, int axis) { (void)opened; return pad->axes[axis]; }
uint16_t SDL_GameControllerGetVendor(void *opened) { return opened == &copies[1] ? 0x28de : 0x045e; }
uint16_t SDL_GameControllerGetProduct(void *opened) { return opened == &copies[1] ? 0x11ff : 0x0b13; }
int SDL_GameControllerGetType(void *opened) { (void)opened; return pad->type; }
