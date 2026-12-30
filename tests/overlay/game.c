/*
 * A stand-in for a fullscreen game, for tests/overlay_session.py. It covers
 * one monitor, hides the cursor, confines it to its window, and writes
 * down every way a real game could notice the keyboard and mouse.
 *
 *   game.exe <log file> [monitor index | x,y,width,height] [look] [d3d9] [remake]
 *
 *   look   puts the cursor back in the middle on every frame it is in front,
 *          as a camera does
 *   d3d9   draws through an exclusive fullscreen Direct3D 9 device
 *   remake   on B hides its window and shows it again, and on W four seconds
 *          later. Wine's Wayland driver makes another window for that
 *
 * Log lines are "<ms> <kind> <value>":
 *   key, char, button, move    window messages
 *   raw-key, raw-button, raw-move   raw input
 *   cursor  what GetCursorPos says, when it changes and the game is in front
 *   async   a key or button that GetAsyncKeyState says is down or up
 *   active, foreground, clip, minimized   state, when it changes
 *   drawn  how many frames there were, a few times a second
 *   remade  the window is there again
 */
#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static FILE *out;
static HWND window;
static RECT monitor;
static int want_monitor, look, remake;
static DWORD remake_at;
static IDirect3DDevice9 *device;
static D3DPRESENT_PARAMETERS params;

static void put( const char *kind, const char *format, ... )
{
    va_list args;
    fprintf( out, "%lu %s ", GetTickCount(), kind );
    va_start( args, format );
    vfprintf( out, format, args );
    va_end( args );
    fputc( '\n', out );
    fflush( out );
}

static void confine( void )
{
    /* Wine takes the whole screen for no limit at all. */
    RECT rect = { monitor.left + 1, monitor.top + 1, monitor.right - 1, monitor.bottom - 1 };
    ClipCursor( &rect );
}

static LRESULT CALLBACK window_proc( HWND hwnd, UINT msg, WPARAM wp, LPARAM lp )
{
    switch (msg)
    {
    case WM_KEYDOWN: case WM_SYSKEYDOWN: put( "key", "%02x down", (int)wp );
        if (remake && (wp == 'B' || wp == 'W')) remake_at = GetTickCount() + (wp == 'W' ? 4000 : 0);
        break;
    case WM_KEYUP: case WM_SYSKEYUP: put( "key", "%02x up", (int)wp ); break;
    case WM_CHAR: put( "char", "%02x", (int)wp ); break;
    case WM_LBUTTONDOWN:
        put( "button", "left down %d %d", LOWORD(lp), HIWORD(lp) );
        confine();
        return 0;
    case WM_LBUTTONUP: put( "button", "left up %d %d", LOWORD(lp), HIWORD(lp) ); return 0;
    case WM_MOUSEMOVE:
        put( "move", "%d %d", (short)LOWORD(lp), (short)HIWORD(lp) );
        return 0;
    case WM_SETCURSOR: SetCursor( NULL ); return TRUE;
    case WM_ACTIVATEAPP:
        put( "active", "%d", (int)wp );
        if (wp) confine(); else ClipCursor( NULL );
        break;
    case WM_INPUT:
    {
        RAWINPUT raw;
        UINT size = sizeof(raw);
        if (GetRawInputData( (HRAWINPUT)lp, RID_INPUT, &raw, &size, sizeof(raw.header) ) == (UINT)-1) break;
        if (raw.header.dwType == RIM_TYPEKEYBOARD)
            put( "raw-key", "%02x %s", raw.data.keyboard.VKey,
                 raw.data.keyboard.Flags & RI_KEY_BREAK ? "up" : "down" );
        else if (raw.header.dwType == RIM_TYPEMOUSE)
        {
            if (raw.data.mouse.usButtonFlags) put( "raw-button", "%04x", raw.data.mouse.usButtonFlags );
            if (raw.data.mouse.lLastX || raw.data.mouse.lLastY)
                put( "raw-move", "%ld %ld", raw.data.mouse.lLastX, raw.data.mouse.lLastY );
        }
        break;
    }
    case WM_DESTROY: PostQuitMessage( 0 ); return 0;
    }
    return DefWindowProcA( hwnd, msg, wp, lp );
}

static BOOL CALLBACK find_monitor( HMONITOR handle, HDC dc, RECT *rect, LPARAM lp )
{
    int *left = (int *)lp;
    if ((*left)--) return TRUE;
    monitor = *rect;
    return FALSE;
}

static void poll_state( void )
{
    static const int keys[] = { VK_LBUTTON, VK_ESCAPE, VK_RETURN, VK_TAB, VK_SPACE, 'A', 'B', 'C', 'W' };
    static POINT cursor;
    POINT at;
    static int down[ARRAYSIZE(keys)], foreground = -1, clipped = -1, minimized = -1;
    RECT clip, screen = { GetSystemMetrics( SM_XVIRTUALSCREEN ), GetSystemMetrics( SM_YVIRTUALSCREEN ) };
    int now;
    unsigned i;

    for (i = 0; i < ARRAYSIZE(keys); i++)
    {
        now = (GetAsyncKeyState( keys[i] ) & 0x8000) != 0;
        if (now != down[i]) put( "async", "%02x %s", keys[i], now ? "down" : "up" );
        down[i] = now;
    }
    now = GetForegroundWindow() == window;
    if (now != foreground) put( "foreground", "%d", now );
    foreground = now;
    if (foreground && GetCursorPos( &at ))
    {
        if (at.x != cursor.x || at.y != cursor.y) put( "cursor", "%ld %ld", at.x, at.y );
        cursor = at;
        at.x = (monitor.left + monitor.right) / 2;
        at.y = (monitor.top + monitor.bottom) / 2;
        if (look && (at.x != cursor.x || at.y != cursor.y))
        {
            SetCursorPos( at.x, at.y );
            cursor = at;
        }
    }
    now = IsIconic( window ) != 0;
    if (now != minimized) put( "minimized", "%d", now );
    minimized = now;
    screen.right = screen.left + GetSystemMetrics( SM_CXVIRTUALSCREEN );
    screen.bottom = screen.top + GetSystemMetrics( SM_CYVIRTUALSCREEN );
    GetClipCursor( &clip );
    now = !EqualRect( &clip, &screen );
    if (now != clipped) put( "clip", "%d", now );
    clipped = now;
}

/* Solid magenta with a moving green bar: easy to tell from a panel. */
static void draw( int frame )
{
    int width = monitor.right - monitor.left, height = monitor.bottom - monitor.top;
    RECT bar = { frame * 4 % width, height - 20, frame * 4 % width + 60, height };

    if (device)
    {
        D3DRECT rect = { bar.left, bar.top, min( bar.right, width ), bar.bottom };
        HRESULT hr = IDirect3DDevice9_TestCooperativeLevel( device );
        if (hr == D3DERR_DEVICENOTRESET) hr = IDirect3DDevice9_Reset( device, &params );
        if (FAILED(hr)) return;
        IDirect3DDevice9_Clear( device, 0, NULL, D3DCLEAR_TARGET, 0xffff00ff, 1.0f, 0 );
        IDirect3DDevice9_Clear( device, 1, &rect, D3DCLEAR_TARGET, 0xff00ff00, 1.0f, 0 );
        IDirect3DDevice9_Present( device, NULL, NULL, NULL, NULL );
    }
    else
    {
        static HBRUSH back, front;
        HDC dc = GetDC( window );
        RECT all = { 0, 0, width, height - 20 }, strip = { 0, height - 20, width, height };
        if (!back) back = CreateSolidBrush( RGB(255, 0, 255) ), front = CreateSolidBrush( RGB(0, 255, 0) );
        FillRect( dc, &all, back );
        FillRect( dc, &strip, back );
        FillRect( dc, &bar, front );
        ReleaseDC( window, dc );
    }
}

int main( int argc, char **argv )
{
    WNDCLASSA class = { 0, window_proc, 0, 0, GetModuleHandleA( NULL ), 0, 0, 0, 0, "FerestreTestGame" };
    RAWINPUTDEVICE raw[2] = { { 1, 6 }, { 1, 2 } };
    int i, frame = 0, d3d9 = 0, width = 0, height = 0;
    RECT place = { 0 };
    MSG msg;

    if (argc < 2 || !(out = fopen( argv[1], "w" ))) return 2;
    for (i = 2; i < argc; i++)
    {
        if (!strcmp( argv[i], "look" )) look = 1;
        else if (!strcmp( argv[i], "d3d9" )) d3d9 = 1;
        else if (!strcmp( argv[i], "remake" )) remake = 1;
        else if (sscanf( argv[i], "%ld,%ld,%d,%d", &place.left, &place.top, &width, &height ) != 4)
            want_monitor = atoi( argv[i] );
    }
    SetProcessDPIAware();
    i = want_monitor;
    EnumDisplayMonitors( 0, NULL, find_monitor, (LPARAM)&i );
    if (width)
    {
        SetRect( &monitor, place.left, place.top, place.left + width, place.top + height );
    }
    width = monitor.right - monitor.left;
    height = monitor.bottom - monitor.top;
    if (!width) return 3;
    put( "monitor", "%ld %ld %d %d", monitor.left, monitor.top, width, height );
    RegisterClassA( &class );
    window = CreateWindowExA( WS_EX_TOPMOST, class.lpszClassName, "Ferestre test game", WS_POPUP | WS_VISIBLE,
                              monitor.left, monitor.top, width, height, 0, 0, class.hInstance, NULL );
    raw[0].hwndTarget = raw[1].hwndTarget = window;
    if (!RegisterRawInputDevices( raw, 2, sizeof(raw[0]) )) return 4;
    SetForegroundWindow( window );
    confine();
    if (d3d9)
    {
        IDirect3D9 *api = Direct3DCreate9( D3D_SDK_VERSION );
        HRESULT hr;
        params.BackBufferWidth = width;
        params.BackBufferHeight = height;
        params.BackBufferFormat = D3DFMT_X8R8G8B8;
        params.SwapEffect = D3DSWAPEFFECT_DISCARD;
        params.hDeviceWindow = window;
        params.PresentationInterval = D3DPRESENT_INTERVAL_ONE;
        hr = IDirect3D9_CreateDevice( api, want_monitor, D3DDEVTYPE_HAL, window,
                                      D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, &device );
        put( "d3d9", "%08lx", hr );
        if (FAILED(hr)) return 5;
    }
    put( "ready", "1" );
    for (;;)
    {
        while (PeekMessageA( &msg, 0, 0, 0, PM_REMOVE ))
        {
            if (msg.message == WM_QUIT) return 0;
            TranslateMessage( &msg );
            DispatchMessageA( &msg );
        }
        if (remake_at && (int)(GetTickCount() - remake_at) >= 0)
        {
            remake_at = 0;
            ShowWindow( window, SW_HIDE );
            Sleep( 200 );
            ShowWindow( window, SW_SHOW );
            SetForegroundWindow( window );
            put( "remade", "1" );
        }
        poll_state();
        draw( frame++ );
        if (!(frame % 12)) put( "drawn", "%d", frame );
        Sleep( 15 );
    }
}
