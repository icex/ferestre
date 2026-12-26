/*
 * A game for tests/overlay_pads.py: a fullscreen window, and what it sees of
 * the gamepads. One line on standard output whenever that is something else:
 *
 *   xinput0 BUTTONS LEFT RIGHT and the sticks   XInputGetState
 *   dinput0 the axes, the D-pad and the buttons IDirectInputDevice8::GetDeviceState
 *   raw0 the report                             WM_INPUT, also if it is the same
 *
 * The number tells the pads apart. Axes are in steps, as a stick at rest is not
 * quite still.
 */
#define COBJMACROS
#define DIRECTINPUT_VERSION 0x0800
#include <math.h>
#include <stdio.h>
#include <windows.h>
#include <xinput.h>
#include <dinput.h>

#define PADS 4

static HWND window;
static struct pad
{
    GUID id;
    IDirectInputDevice8W *device;
} pads[PADS];

static void tell( const char *name, int number, const char *state, char *last )
{
    if (last && !strcmp( last, state )) return;
    if (last) strcpy( last, state );
    printf( "%s%d %s\n", name, number, state );
    fflush( stdout );
}

static int step( int value )
{
    return floor( (value + 4096) / 8192.0 );
}

static int look_xinput(void)
{
    static char last[PADS][128];
    int i, found = 0;

    for (i = 0; i < PADS; i++)
    {
        char state[128] = "none";
        XINPUT_STATE xi;
        if (!XInputGetState( i, &xi ))
        {
            const XINPUT_GAMEPAD *pad = &xi.Gamepad;
            sprintf( state, "%04x %d %d %d %d %d %d", pad->wButtons, (pad->bLeftTrigger + 32) / 64,
                     (pad->bRightTrigger + 32) / 64, step( pad->sThumbLX ), step( pad->sThumbLY ),
                     step( pad->sThumbRX ), step( pad->sThumbRY ) );
            found++;
        }
        if (last[i][0] || strcmp( state, "none" )) tell( "xinput", i, state, last[i] );
    }
    return found;
}

static BOOL CALLBACK add( const DIDEVICEINSTANCEW *found, void *dinput )
{
    int i;

    for (i = 0; i < PADS; i++)
        if (pads[i].device && IsEqualGUID( &pads[i].id, &found->guidInstance )) return DIENUM_CONTINUE;
    for (i = 0; i < PADS && pads[i].device; i++) {}
    if (i == PADS || IDirectInput8_CreateDevice( (IDirectInput8W *)dinput, &found->guidInstance, &pads[i].device, NULL ))
        return DIENUM_CONTINUE;
    pads[i].id = found->guidInstance;
    IDirectInputDevice8_SetDataFormat( pads[i].device, &c_dfDIJoystick );
    IDirectInputDevice8_SetCooperativeLevel( pads[i].device, window, DISCL_BACKGROUND | DISCL_NONEXCLUSIVE );
    IDirectInputDevice8_Acquire( pads[i].device );
    return DIENUM_CONTINUE;
}

static void look_dinput( int expected )
{
    static IDirectInput8W *dinput;
    static DWORD looked;
    static char last[PADS][128];
    int i, j, found = 0;

    for (i = 0; i < PADS; i++)
    {
        char state[128], *end = state;
        DIJOYSTATE js;
        if (!pads[i].device) continue;
        IDirectInputDevice8_Poll( pads[i].device );
        if (IDirectInputDevice8_GetDeviceState( pads[i].device, sizeof(js), &js ))
        {
            IDirectInputDevice8_Release( pads[i].device );
            pads[i].device = NULL;
            tell( "dinput", i, "none", last[i] );
            continue;
        }
        found++;
        for (j = 0; j < 6; j++) end += sprintf( end, "%d ", step( (&js.lX)[j] - 32767 ) );
        end += sprintf( end, "%ld ", js.rgdwPOV[0] );
        for (j = 0; j < 16; j++) *end++ = js.rgbButtons[j] ? '1' : '0';
        *end = 0;
        tell( "dinput", i, state, last[i] );
    }
    /* this takes a while */
    if (found >= max( expected, 1 ) || GetTickCount() - looked < 500) return;
    looked = GetTickCount();
    if (!dinput) DirectInput8Create( GetModuleHandleW( NULL ), DIRECTINPUT_VERSION, &IID_IDirectInput8W, (void **)&dinput, NULL );
    if (dinput) IDirectInput8_EnumDevices( dinput, DI8DEVCLASS_GAMECTRL, add, dinput, DIEDFL_ATTACHEDONLY );
}

static LRESULT CALLBACK window_proc( HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam )
{
    static HANDLE known[PADS];
    BYTE buffer[1024];
    RAWINPUT *raw = (RAWINPUT *)buffer;
    UINT i, size = sizeof(buffer);

    if (msg == WM_INPUT && GetRawInputData( (HRAWINPUT)lparam, RID_INPUT, raw, &size, sizeof(raw->header) ) != ~0u
        && raw->header.dwType == RIM_TYPEHID)
    {
        const RAWHID *hid = &raw->data.hid;
        char state[256];
        int number;
        for (number = 0; number < PADS - 1 && known[number] && known[number] != raw->header.hDevice; number++) {}
        known[number] = raw->header.hDevice;
        for (i = 0; i < min( hid->dwSizeHid * hid->dwCount, 100 ); i++) sprintf( state + i * 2, "%02x", hid->bRawData[i] );
        tell( "raw", number, state, NULL );
    }
    return DefWindowProcW( hwnd, msg, wparam, lparam );
}

int main(void)
{
    WNDCLASSW class = {.lpfnWndProc = window_proc, .lpszClassName = L"pads", .hInstance = GetModuleHandleW( NULL ),
                       .hbrBackground = GetStockObject( DKGRAY_BRUSH )};
    RAWINPUTDEVICE raw[2] = {{1, 4, RIDEV_INPUTSINK}, {1, 5, RIDEV_INPUTSINK}};
    MSG msg;

    RegisterClassW( &class );
    window = CreateWindowW( L"pads", L"Pad game", WS_POPUP | WS_VISIBLE, 0, 0, GetSystemMetrics( SM_CXSCREEN ),
                            GetSystemMetrics( SM_CYSCREEN ), NULL, NULL, class.hInstance, NULL );
    SetForegroundWindow( window );
    raw[0].hwndTarget = raw[1].hwndTarget = window;
    RegisterRawInputDevices( raw, 2, sizeof(*raw) );
    for (;;)
    {
        while (PeekMessageW( &msg, NULL, 0, 0, PM_REMOVE ))
        {
            if (msg.message == WM_QUIT) return 0;
            DispatchMessageW( &msg );
        }
        look_dinput( look_xinput() );
        Sleep( 3 );
    }
}
