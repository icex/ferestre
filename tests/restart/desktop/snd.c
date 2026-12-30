/* Sound with WASAPI: snd.exe LOG [capture]. A tone of 440 Hz, driven by events; says every second how it goes. */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <math.h>
#include <stdio.h>
#include <string.h>
static FILE *out; static void put(const char *k, const char *f, ...) { va_list a; fprintf(out, "%lu %s ", GetTickCount(), k); va_start(a, f); vfprintf(out, f, a); va_end(a); fputc('\n', out); fflush(out); }
#define CK(x) do { HRESULT h_ = (x); if (FAILED(h_)) { put("FAILED", "%s: %08lx", #x, h_); return 1; } } while (0)
static WAVEFORMATEX fmt = {WAVE_FORMAT_PCM, 2, 48000, 192000, 4, 16, 0};
struct stream { IAudioClient *c; IAudioRenderClient *r; IAudioCaptureClient *k; IAudioClock *clock; HANDLE ev; UINT32 size; };
static int make(struct stream *s, EDataFlow flow, IMMDeviceEnumerator *e)
{
    IMMDevice *d; memset(s, 0, sizeof *s); CK(IMMDeviceEnumerator_GetDefaultAudioEndpoint(e, flow, eConsole, &d)); CK(IMMDevice_Activate(d, &IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&s->c));
    CK(IAudioClient_Initialize(s->c, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 400000, 0, &fmt, NULL)); s->ev = CreateEventA(0, 0, 0, 0); CK(IAudioClient_SetEventHandle(s->c, s->ev)); CK(IAudioClient_GetBufferSize(s->c, &s->size));
    if (flow == eRender) CK(IAudioClient_GetService(s->c, &IID_IAudioRenderClient, (void **)&s->r)); else CK(IAudioClient_GetService(s->c, &IID_IAudioCaptureClient, (void **)&s->k));
    CK(IAudioClient_GetService(s->c, &IID_IAudioClock, (void **)&s->clock)); CK(IAudioClient_Start(s->c)); IMMDevice_Release(d); return 0;
}
int main(int c, char **v)
{
    IMMDeviceEnumerator *e; struct stream p, q; int capture = c > 2 && !strcmp(v[2], "capture"), late = 0, back = 0; unsigned n = 0, events = 0, got = 0; double loud = 0; DWORD t = GetTickCount(), made = 0; UINT64 pos, freq, last = 0; char control[1024];
    if (c < 2 || !(out = fopen(v[1], "a"))) return 2;
    snprintf(control, sizeof control, "%s.ctl", v[1]); CoInitializeEx(0, 0); CK(CoCreateInstance(&CLSID_MMDeviceEnumerator, 0, CLSCTX_ALL, &IID_IMMDeviceEnumerator, (void **)&e)); if (make(&p, eRender, e)) return 1; if (capture && make(&q, eCapture, e)) return 1;
    put("ready", "size %u", p.size);
    for (;;)
    {
        UINT32 pad, i, frames; BYTE *b; HRESULT h; DWORD w = WaitForSingleObject(p.ev, 200); FILE *f;
        if (w) late++; else events++;
        if (FAILED(h = IAudioClient_GetCurrentPadding(p.c, &pad))) { put("error", "GetCurrentPadding %08lx", h); IAudioClient_Release(p.c); while (make(&p, eRender, e)) Sleep(500); put("made", "again"); last = 0; continue; }
        frames = p.size - pad;
        if (frames && SUCCEEDED(h = IAudioRenderClient_GetBuffer(p.r, frames, &b))) { for (i = 0; i < frames; i++, n++) ((short *)b)[2 * i] = ((short *)b)[2 * i + 1] = (short)(8000 * sin(fmod(n * 440.0, 48000) * 2 * 3.14159265 / 48000)); if (FAILED(h = IAudioRenderClient_ReleaseBuffer(p.r, frames, 0))) put("error", "ReleaseBuffer %08lx", h); }
        else if (frames) put("error", "GetBuffer %08lx", h);
        if (FAILED(h = IAudioClock_GetPosition(p.clock, &pos, NULL)) || FAILED(IAudioClock_GetFrequency(p.clock, &freq))) put("error", "GetPosition %08lx", h); else { if (pos < last) { back++; put("error", "position %I64u after %I64u", pos, last); } last = pos; }
        if (capture) { UINT32 k; DWORD fl; while (SUCCEEDED(h = IAudioCaptureClient_GetNextPacketSize(q.k, &k)) && k) { if (FAILED(h = IAudioCaptureClient_GetBuffer(q.k, &b, &k, &fl, 0, 0))) break; for (i = 0; i < k && !(fl & AUDCLNT_BUFFERFLAGS_SILENT); i++) loud += fabs(((short *)b)[2 * i]); got += k; IAudioCaptureClient_ReleaseBuffer(q.k, k); } if (FAILED(h)) { put("error", "capture %08lx", h); IAudioClient_Release(q.c); while (make(&q, eCapture, e)) Sleep(500); put("made", "capture again"); } }
        if (GetTickCount() - t >= 1000) { put("second", "events %u late %d position %I64u frames %u captured %u loud %.0f", events, late, pos * 48000 / freq, n, got, got ? loud / got : 0); events = late = got = 0; loud = 0; t = GetTickCount(); }
        if ((f = fopen(control, "r"))) { char l[64] = ""; fgets(l, 64, f); fclose(f); DeleteFileA(control); if (!strncmp(l, "quit", 4)) return 0; if (!strncmp(l, "other", 5)) { struct stream o; made = GetTickCount(); if (!make(&o, eRender, e)) { put("did", "other"); IAudioClient_Stop(o.c); IAudioClient_Release(o.c); } } }
    }
}
