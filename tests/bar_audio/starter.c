/*
 * A launcher: starts PROGRAM ("-": none, only the command line) with exactly
 * the command line LINE, and waits for it.
 *
 *   starter.exe PROGRAM LINE
 */
#include <stdio.h>
#include <windows.h>

int main(int argc, char **argv)
{
    STARTUPINFOA startup = {.cb = sizeof(startup)};
    PROCESS_INFORMATION process;
    const char *program;

    if (argc != 3)
        return 2;
    program = strcmp(argv[1], "-") ? argv[1] : NULL;
    if (!CreateProcessA(program, argv[2], NULL, NULL, FALSE, 0, NULL, NULL, &startup, &process)) {
        printf("CreateProcess: %lu\n", GetLastError());
        return 1;
    }
    WaitForSingleObject(process.hProcess, INFINITE);
    return 0;
}
