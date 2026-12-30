// Shared by frames11.cpp and frames12.cpp, which are the programs of the study about a
// restart (tests with a window) without their window: what a window shows belongs to
// the desktop too, and must be let go first. Each picture is made out of the one before
// it, on the card only, and compared with what the processor makes of it.
//   frames1x.exe [FRAMES] [MILLISECONDS TO SLEEP] [shader that is used only from this frame on]
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdint.h>
#include <vector>
#include <d3dcompiler.h>
#include <dxgi1_4.h>
#define W 128
#define SW 640
#define SH 480
/* FRAMES_LOG=FILE: says it all there, after what is in it, and not on the terminal, which not every launcher passes on. */
static FILE *lg = getenv("FRAMES_LOG") ? fopen(getenv("FRAMES_LOG"), "a") : stdout; static void say(const char *f, ...) { va_list a; va_start(a, f); vfprintf(lg, f, a); va_end(a); fputc('\n', lg); fflush(lg); }
#define CK(x) do { HRESULT h_ = (x); if (FAILED(h_)) { say("FAILED %s: %08lx", #x, h_); ExitProcess(3); } } while (0)
static ID3DBlob *comp(const char *s, const char *e, const char *t) { ID3DBlob *b = 0, *err = 0; HRESULT h = D3DCompile(s, strlen(s), 0, 0, 0, e, t, 0, 0, &b, &err); if (FAILED(h)) { say("compile %s %08lx %s", e, h, err ? (char*)err->GetBufferPointer() : ""); ExitProcess(4); } return b; }
/* the reference that the processor computes: what the pictures on the graphics card must contain after n frames */
static std::vector<uint32_t> refp(W * W), base(W * W), refb(1024);
static void ref_init() { uint32_t x = 12345; for (auto &v : base) { x = x * 1103515245 + 12345; v = x; } for (int i = 0; i < 1024; i++) refb[i] = i; }
static void ref_step(uint32_t f) { for (uint32_t y = 0; y < W; y++) for (uint32_t x = 0; x < W; x++) { auto &p = refp[y * W + x]; p = p * 1664525u + 1013904223u + x + y * 128u + f + base[y * W + x]; } for (uint32_t i = 0; i < 1024; i++) refb[i] = refb[i] * 22695477u + f + i; }
static const char *hlsl = R"(
cbuffer C : register(b0) { uint frame; float ang; uint2 pad; };
Texture2D<uint> prev : register(t0); Texture2D<uint> basetex : register(t1); Texture2D<float4> bc : register(t2); SamplerState smp : register(s0);
RWStructuredBuffer<uint> buf : register(u0);
float4 vs_full(uint id : SV_VertexID) : SV_Position { return float4(id == 1 ? 3 : -1, id == 2 ? 3 : -1, 0, 1); }
uint ps_state(float4 p : SV_Position) : SV_Target { int3 c = int3(p.xy, 0); return prev.Load(c) * 1664525u + 1013904223u + (uint)c.x + (uint)c.y * 128u + frame + basetex.Load(c); }
[numthreads(64,1,1)] void cs_buf(uint3 i : SV_DispatchThreadID) { buf[i.x] = buf[i.x] * 22695477u + frame + i.x; }
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
V vs_quad(uint id : SV_VertexID, uint inst : SV_InstanceID) { float2 q = float2((id == 1 || id == 2 || id == 4) ? 1 : 0, (id >= 2 && id != 3) ? 1 : 0); float2 c = (q - 0.5) * 1.1; float a = ang + inst * 0.8; V v; v.p = float4((c.x * cos(a) - c.y * sin(a)) * 0.75, c.x * sin(a) + c.y * cos(a), 0.2 + 0.3 * inst, 1); v.t = q; return v; }
float4 ps_quad(V v) : SV_Target { uint s = prev.Load(int3(v.t * 128, 0)); float4 n = float4((s >> 24) & 255, (s >> 16) & 255, (s >> 8) & 255, 255) / 255; return lerp(bc.Sample(smp, v.t * 2), n, 0.35); }
float4 ps_late(V v) : SV_Target { return float4(1 - bc.Sample(smp, v.t).rgb, 1); }
)";
static std::vector<uint8_t> bc1(int w) { std::vector<uint8_t> v; for (int y = 0; y < w / 4; y++) for (int x = 0; x < w / 4; x++) { uint16_t c0 = ((x * 31 / (w / 4)) << 11) | 0x3e0, c1 = (y * 31 / (w / 4)); if (c0 < c1) std::swap(c0, c1); uint8_t b[8] = {(uint8_t)c0, (uint8_t)(c0 >> 8), (uint8_t)c1, (uint8_t)(c1 >> 8), 0x0f, 0x0f, 0xf0, 0xf0}; v.insert(v.end(), b, b + 8); } return v; }
struct Meter { uint32_t n = 0, bad = 0; LARGE_INTEGER f, last, sec; double worst = 0; int k = 0; Meter() { QueryPerformanceFrequency(&f); QueryPerformanceCounter(&last); sec = last; }
  void frame(const uint32_t *p, size_t pitch, const uint32_t *b, bool other, HRESULT removed) { int e = 0; for (int y = 0; y < W; y++) e += memcmp((char*)p + y * pitch, &refp[y * W], W * 4) != 0; int eb = memcmp(b, refb.data(), 4096) != 0; if (e || eb || other) { if (bad++ < 5) say("frame %u: WRONG: %d lines of the picture, buffer %d, sparse %d", n, e, eb, other); }
    if (removed != S_OK) { say("frame %u: DEVICE REMOVED %08lx", n, removed); ExitProcess(5); }
    LARGE_INTEGER t; QueryPerformanceCounter(&t); double ms = (t.QuadPart - last.QuadPart) * 1e3 / f.QuadPart; last = t; if (ms > 400 && n > 5) say("frame %u: %.0f ms since the last one, tick count %llu", n, ms, GetTickCount64()); n++; k++; if ((t.QuadPart - sec.QuadPart) > 2 * f.QuadPart) { say("frame %u: all right so far, wrong frames %u, %.0f fps", n, bad, k / ((t.QuadPart - sec.QuadPart) * 1.0 / f.QuadPart)); sec = t; k = 0; } } };
/* FRAMES_WINDOW=1: each picture is shown in a window too, as a game does it. What is drawn, and its hash, stay the same. */
static LRESULT CALLBACK heard(HWND h, UINT m, WPARAM w, LPARAM l) { return DefWindowProcA(h, m, w, l); }
static HWND window() { if (!getenv("FRAMES_WINDOW")) return 0; WNDCLASSA c{}; c.lpfnWndProc = heard; c.lpszClassName = "frames"; RegisterClassA(&c); RECT r{0, 0, SW, SH}; AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, 0); return CreateWindowA("frames", "frames", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 20, 20, r.right - r.left, r.bottom - r.top, 0, 0, 0, 0); }
static void pump() { MSG m; while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&m); }
static void shown(HRESULT h) { static HRESULT last = S_OK; static int n; if (h != last) say("shown: %08lx after %d pictures", h, n); last = h; n++; if (h == DXGI_ERROR_DEVICE_REMOVED || h == DXGI_ERROR_DEVICE_RESET) ExitProcess(5); }
static uint64_t drawn = 0xcbf29ce484222325ull;
static void see(const void *p, size_t pitch) { for (int y = 0; y < SH; y++) { auto *w = (const uint32_t *)((const char *)p + y * pitch); for (int x = 0; x < SW; x++) drawn = (drawn ^ w[x]) * 0x100000001b3ull; } }
static int end(Meter &m) { say("drawn %016llx", (unsigned long long)drawn); say("final %s, wrong frames %u of %u", m.bad ? "BAD" : "good", m.bad, m.n); return m.bad != 0; }
static int arg(int c, char **v, int n, int other) { return c > n ? atoi(v[n]) : other; }
