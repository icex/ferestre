/* Windows that draw once and say what they get. probe.exe LOG [popup] [second]; LOG.ctl takes one line, see command(). */
#include <windows.h>
#include <stdio.h>
#include <string.h>
static FILE *out; static char control[1024]; static HWND win, popup, second; static int paints, locked, hidden, noted;
static void put(const char *k, const char *f, ...) { va_list a; fprintf(out, "%lu %s ", GetTickCount(), k); va_start(a, f); vfprintf(out, f, a); va_end(a); fputc('\n', out); fflush(out); }
static void box(HDC dc, int l, int t, int r, int b, COLORREF c) { RECT x = {l, t, r, b}; HBRUSH h = CreateSolidBrush(c); FillRect(dc, &x, h); DeleteObject(h); }
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    const char *n = h == win ? "main" : h == popup ? "popup" : h == second ? "second" : "?";
    switch (m)
    {
    case WM_PAINT: { PAINTSTRUCT p; HDC dc = BeginPaint(h, &p); RECT c; GetClientRect(h, &c); int e = GetWindowLongPtrA(h, GWLP_USERDATA);
        box(dc, 0, 0, c.right, c.bottom, e == 1 ? RGB(200, 60, 40) : e == 2 ? RGB(40, 160, 60) : RGB(40, 80, 200)); box(dc, 20, 20, 60, 60, RGB(255, 255, 0)); box(dc, c.right - 40, c.bottom - 40, c.right - 20, c.bottom - 20, RGB(255, 0, 255));
        EndPaint(h, &p); paints++; put("paint", "%s %d", n, paints); return 0; }
    case WM_KEYDOWN: put("key", "%02x down", (int)w); break;
    case WM_KEYUP: put("key", "%02x up", (int)w); break;
    case WM_CHAR: put("char", "%02x", (int)w); break;
    case WM_LBUTTONDOWN: put("button", "%s down %d %d", n, (short)LOWORD(l), (short)HIWORD(l)); return 0;
    case WM_LBUTTONUP: put("button", "%s up %d %d", n, (short)LOWORD(l), (short)HIWORD(l)); return 0;
    case WM_MOUSEMOVE: put("move", "%s %d %d", n, (short)LOWORD(l), (short)HIWORD(l)); return 0;
    case WM_SETCURSOR: if (LOWORD(l) == HTCLIENT) { SetCursor(hidden ? NULL : LoadCursorA(NULL, (LPCSTR)IDC_CROSS)); return TRUE; } break;
    case WM_SIZE: put("size", "%s %d %d %d", n, (int)w, LOWORD(l), HIWORD(l)); break;
    case WM_MOVE: put("pos", "%s %d %d", n, (short)LOWORD(l), (short)HIWORD(l)); break;
    case WM_DISPLAYCHANGE: put("display", "%s %d %d", n, LOWORD(l), HIWORD(l)); break;
    case WM_ACTIVATEAPP: put("active", "%s %d", n, (int)w); break;
    case WM_ACTIVATE: put("activate", "%s %d", n, (int)LOWORD(w)); break;
    case WM_STYLECHANGED: { STYLESTRUCT *s = (void *)l; put("style", "%s %08lx", n, s->styleNew); break; }
    case WM_CLIPBOARDUPDATE: put("clipboard-changed", "%s", n); break;
    case WM_INPUT: { RAWINPUT r; UINT s = sizeof(r); if (GetRawInputData((HRAWINPUT)l, RID_INPUT, &r, &s, sizeof(r.header)) != (UINT)-1 && r.header.dwType == RIM_TYPEMOUSE && (r.data.mouse.lLastX || r.data.mouse.lLastY)) put("raw-move", "%ld %ld", r.data.mouse.lLastX, r.data.mouse.lLastY); break; }
    case WM_DESTROY: PostQuitMessage(0); return 0;
    }
    return DefWindowProcA(h, m, w, l);
}
static void clip_text(void)
{
    HANDLE d; if (!OpenClipboard(win)) { put("clipboard", "busy"); return; }
    d = GetClipboardData(CF_UNICODETEXT); if (d) { char b[200] = ""; WideCharToMultiByte(CP_UTF8, 0, GlobalLock(d), -1, b, 199, 0, 0); GlobalUnlock(d); put("clipboard", "is %s", b); } else put("clipboard", "is empty"); CloseClipboard();
}
static void use_gl(void)
{
    HMODULE m = LoadLibraryA("opengl32"); HGLRC (WINAPI *make)(HDC) = (void *)GetProcAddress(m, "wglCreateContext"); BOOL (WINAPI *cur)(HDC, HGLRC) = (void *)GetProcAddress(m, "wglMakeCurrent"); PIXELFORMATDESCRIPTOR pf = {sizeof pf, 1, PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER, 0, 32}; HDC dc = GetDC(win); HGLRC gl; SetPixelFormat(dc, ChoosePixelFormat(dc, &pf), &pf); gl = make(dc); put("gl", "%d", gl && cur(dc, gl)); 
}
static int command(void)
{
    char l[256] = ""; RECT r; MONITORINFO mi = {sizeof(mi)}; static WINDOWPLACEMENT wp = {sizeof(wp)}; FILE *f = fopen(control, "r"); if (!f) return 0;
    fgets(l, 255, f); fclose(f); DeleteFileA(control); l[strcspn(l, "\r\n")] = 0; GetMonitorInfoA(MonitorFromWindow(win, MONITOR_DEFAULTTOPRIMARY), &mi); r = mi.rcMonitor;
    if (!strcmp(l, "quit")) return 1;
    if (!strcmp(l, "full 1")) { GetWindowPlacement(win, &wp); SetWindowLongA(win, GWL_STYLE, WS_POPUP | WS_VISIBLE); SetWindowPos(win, HWND_TOP, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED); }
    if (!strcmp(l, "full 0")) { SetWindowLongA(win, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE); SetWindowPlacement(win, &wp); SetWindowPos(win, 0, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED); }
    if (!strcmp(l, "max 1")) ShowWindow(win, SW_MAXIMIZE);
    if (!strcmp(l, "max 0")) ShowWindow(win, SW_RESTORE);
    if (!strcmp(l, "lock 1")) { RECT c; hidden = 1; GetClientRect(win, &c); MapWindowPoints(win, 0, (POINT *)&c, 2); InflateRect(&c, -4, -4); SetCursor(NULL); ClipCursor(&c); locked = 1; }
    if (!strcmp(l, "confine 1")) { RECT c; GetClientRect(win, &c); MapWindowPoints(win, 0, (POINT *)&c, 2); InflateRect(&c, -4, -4); ClipCursor(&c); }
    if (!strcmp(l, "lock 0")) { hidden = 0; ClipCursor(NULL); SetCursor(LoadCursorA(NULL, (LPCSTR)IDC_CROSS)); locked = 0; }
    if (!strncmp(l, "size ", 5)) { int w, h; sscanf(l + 5, "%d %d", &w, &h); SetWindowPos(win, 0, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE); }
    if (!strncmp(l, "title ", 6)) SetWindowTextA(win, l + 6);
    if (!strncmp(l, "copy ", 5) && OpenClipboard(win)) { HANDLE d = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 2 * strlen(l + 5) + 2); MultiByteToWideChar(CP_UTF8, 0, l + 5, -1, GlobalLock(d), strlen(l + 5) + 1); GlobalUnlock(d); EmptyClipboard(); SetClipboardData(CF_UNICODETEXT, d); CloseClipboard(); }
    if (!strcmp(l, "gl")) use_gl();
    if (!strcmp(l, "paste")) clip_text();
    if (!strcmp(l, "repaint")) InvalidateRect(win, NULL, TRUE);
    if (!strcmp(l, "state")) { GetWindowRect(win, &r); put("state", "style %08lx rect %ld %ld %ld %ld screen %d %d monitors %d dpi %u", GetWindowLongA(win, GWL_STYLE), r.left, r.top, r.right, r.bottom, GetSystemMetrics(0), GetSystemMetrics(1), GetSystemMetrics(SM_CMONITORS), GetDpiForWindow(win)); }
    put("did", "%s", l); return 0;
}
int main(int c, char **v)
{
    WNDCLASSA k = {0}; MSG m; RAWINPUTDEVICE rd = {1, 2, 0, 0}; int i, quit = 0; HBITMAP color, mask; ICONINFO ii = {TRUE}; HDC s, d; HICON icon; if (c < 2 || !(out = fopen(v[1], "a"))) return 2; snprintf(control, sizeof control, "%s.ctl", v[1]);
    SetProcessDPIAware(); s = GetDC(0); d = CreateCompatibleDC(s); color = CreateCompatibleBitmap(s, 48, 48); mask = CreateBitmap(48, 48, 1, 1, NULL); SelectObject(d, color); box(d, 0, 0, 48, 48, RGB(0, 255, 0)); SelectObject(d, mask); PatBlt(d, 0, 0, 48, 48, BLACKNESS); DeleteDC(d); ii.hbmColor = color; ii.hbmMask = mask; icon = CreateIconIndirect(&ii);
    k.lpfnWndProc = proc; k.lpszClassName = "Probe"; k.hIcon = icon; RegisterClassA(&k);
    win = CreateWindowA("Probe", "Probe main", WS_OVERLAPPEDWINDOW, 100, 80, 640, 480, 0, 0, 0, 0); ShowWindow(win, SW_SHOW); UpdateWindow(win);
    for (i = 2; i < c; i++) { if (!strcmp(v[i], "popup")) { popup = CreateWindowExA(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, "Probe", "", WS_POPUP, 300, 260, 160, 120, win, 0, 0, 0); SetWindowLongPtrA(popup, GWLP_USERDATA, 1); ShowWindow(popup, SW_SHOWNOACTIVATE); InvalidateRect(popup, 0, 1); }
      if (!strcmp(v[i], "gl")) use_gl();
      if (!strcmp(v[i], "second")) { second = CreateWindowExA(0, "Probe", "Probe second", WS_OVERLAPPEDWINDOW, 820, 200, 320, 240, 0, 0, 0, 0); SetWindowLongPtrA(second, GWLP_USERDATA, 2); ShowWindow(second, SW_SHOWNOACTIVATE); InvalidateRect(second, 0, 1); } }
    rd.hwndTarget = win; RegisterRawInputDevices(&rd, 1, sizeof rd); AddClipboardFormatListener(win); put("ready", "%lu", GetCurrentProcessId());
    while (!quit) { MsgWaitForMultipleObjects(0, NULL, FALSE, 100, QS_ALLINPUT); while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) { if (m.message == WM_QUIT) return 0; TranslateMessage(&m); DispatchMessageA(&m); } if (++noted) quit = command(); }
    put("end", "ok"); return 0;
}
