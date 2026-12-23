/* A game that plays tones, for tests/run-bar-audio-tests.sh.
 *
 *   tone.exe START:LENGTH [START:LENGTH ...]
 *
 * Opens one playback stream for each pair, START milliseconds after the
 * program starts and for LENGTH milliseconds. Prints "playing N" and "closed N"
 * as they come and go.
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <windows.h>
#include <mmsystem.h>

#define RATE 48000

static short tone[RATE * 2];

struct part {
    int number;
    DWORD start, length;
};

static DWORD WINAPI play(void *arg)
{
    struct part *part = arg;
    WAVEFORMATEX format = {WAVE_FORMAT_PCM, 2, RATE, RATE * 4, 4, 16, 0};
    WAVEHDR header = {0};
    HWAVEOUT out;

    Sleep(part->start);
    if (waveOutOpen(&out, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL)) {
        printf("failed %d\n", part->number);
        fflush(stdout);
        return 1;
    }
    header.lpData = (char *)tone;
    header.dwBufferLength = sizeof(tone);
    header.dwFlags = WHDR_BEGINLOOP | WHDR_ENDLOOP;
    header.dwLoops = 100000;
    waveOutPrepareHeader(out, &header, sizeof(header));
    waveOutWrite(out, &header, sizeof(header));
    printf("playing %d\n", part->number);
    fflush(stdout);
    Sleep(part->length);
    waveOutReset(out);
    waveOutUnprepareHeader(out, &header, sizeof(header));
    waveOutClose(out);
    printf("closed %d\n", part->number);
    fflush(stdout);
    return 0;
}

int main(int argc, char **argv)
{
    HANDLE threads[8];
    struct part parts[8];
    int count = 0;

    for (int i = 0; i < RATE; i++)
        tone[i * 2] = tone[i * 2 + 1] = (short)(8000 * sin(i * 2 * 3.14159265 * 440 / RATE));
    for (int i = 1; i < argc && count < 8; i++) {
        unsigned long start, length;
        if (sscanf(argv[i], "%lu:%lu", &start, &length) != 2)
            return 2;
        parts[count] = (struct part){count + 1, start, length};
        threads[count] = CreateThread(NULL, 0, play, &parts[count], 0, NULL);
        count++;
    }
    WaitForMultipleObjects(count, threads, TRUE, INFINITE);
    return 0;
}
