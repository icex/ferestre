/* The game of wine_tools_real.py: writes to the file named by its argument what
 * Windows it sees, whether amstream.dll loads, and whether it has a font. */
#include <windows.h>
#include <stdio.h>

static int CALLBACK found(const LOGFONTA *font, const TEXTMETRICA *metric, DWORD type, LPARAM any)
{
    *(int *)any = 1;
    return 0;
}

int main(int argc, char **argv)
{
    LONG (WINAPI *version)(OSVERSIONINFOW *) =
        (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "RtlGetVersion");
    OSVERSIONINFOW os = { sizeof(os) };
    LOGFONTA font = { 0 };
    int has_font = 0;
    FILE *out = fopen(argc > 1 ? argv[1] : "probe.txt", "w");
    HDC dc = GetDC(0);

    if (!out) return 1;
    version(&os);
    font.lfCharSet = DEFAULT_CHARSET;
    strcpy(font.lfFaceName, "Andale Mono");
    EnumFontFamiliesExA(dc, &font, found, (LPARAM)&has_font, 0);
    fprintf(out, "windows=%lu.%lu\namstream=%d\nandale=%d\n", os.dwMajorVersion, os.dwMinorVersion,
            LoadLibraryA("amstream.dll") != 0, has_font);
    fclose(out);
    return 0;
}
