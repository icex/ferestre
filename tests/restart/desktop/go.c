/* go.exe: starts each line of go.txt, and ends as the first of them does. As a launcher that starts its game. */
#include <windows.h>
#include <stdio.h>
#include <string.h>
int WINAPI WinMain(HINSTANCE a, HINSTANCE b, LPSTR c, int d)
{
    char line[512]; HANDLE first = 0; FILE *f = fopen("go.txt", "r"); if (!f) return 1;
    while (fgets(line, sizeof line, f)) { STARTUPINFOA s = {sizeof s}; PROCESS_INFORMATION p; line[strcspn(line, "\r\n")] = 0; if (!line[0]) continue;
        if (!CreateProcessA(0, line, 0, 0, FALSE, 0, 0, 0, &s, &p)) return 2; if (!first) first = p.hProcess; Sleep(500); }
    WaitForSingleObject(first, INFINITE); return 0;
}
