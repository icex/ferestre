// Judge's own test: a secret that exists only in memory. Its SHA-256 is written at the start; the secret itself only when challenge.txt appears.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
static FILE *lg; static void say(const char *f, ...) { va_list a; va_start(a, f); vfprintf(lg, f, a); va_end(a); fputc('\n', lg); fflush(lg); }
#define CK(x) do { HRESULT h_ = (x); if (FAILED(h_)) { say("FAILED %s %08lx", #x, h_); ExitProcess(3); } } while (0)
static void sha(const void *p, size_t n, uint8_t *o) { BCRYPT_ALG_HANDLE a; BCryptOpenAlgorithmProvider(&a, BCRYPT_SHA256_ALGORITHM, 0, 0); BCRYPT_HASH_HANDLE h; BCryptCreateHash(a, &h, 0, 0, 0, 0, 0); BCryptHashData(h, (PUCHAR)p, n, 0); BCryptFinishHash(h, o, 32, 0); BCryptDestroyHash(h); BCryptCloseAlgorithmProvider(a, 0); }
static char *hex(const uint8_t *p, int n) { static char b[4][140]; static int k; char *s = b[k++ & 3]; for (int i = 0; i < n; i++) sprintf(s + 2 * i, "%02x", p[i]); return s; }
static uint64_t *mem; static size_t per; static volatile LONG64 bad, passes; static uint64_t key;
static uint64_t mix(uint64_t x) { x += 0x9e3779b97f4a7c15ull; x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ull; x = (x ^ (x >> 27)) * 0x94d049bb133111ebull; return x ^ (x >> 31); }
static DWORD WINAPI worker(void *p) { size_t n = (size_t)p; uint64_t *q = mem + n * per; for (size_t i = 0; i < per; i++) q[i] = mix(key + n * per + i);
  for (;;) { for (size_t i = 0; i < per; i++) if (q[i] != mix(key + n * per + i)) InterlockedIncrement64(&bad); InterlockedIncrement64(&passes); Sleep(50); } }
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) { return DefWindowProcA(h, m, w, l); }
#define N 65536
static const char *cs = "cbuffer C:register(b0){uint f;uint3 p;}; RWStructuredBuffer<uint> b:register(u0); [numthreads(64,1,1)] void main(uint3 i:SV_DispatchThreadID){ b[i.x]=b[i.x]*1664525u+1013904223u+f+i.x; }";
int main(int c, char **v)
{
  size_t mb = atoi(v[1]); lg = fopen("judge.log", "a"); uint8_t secret[32], h[64], o[32]; BCryptGenRandom(0, secret, 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG); sha(secret, 32, o);
  say("START pid %lu commitment %s", GetCurrentProcessId(), hex(o, 32)); memcpy(&key, secret, 8); memcpy(h, o, 32); memcpy(h + 32, secret, 32);
  per = (mb << 20) / 32; mem = (uint64_t *)VirtualAlloc(0, mb << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE); for (size_t i = 0; i < 4; i++) CreateThread(0, 0, worker, (void *)i, 0, 0);
  WNDCLASSA wc{}; wc.lpfnWndProc = proc; wc.lpszClassName = "j"; RegisterClassA(&wc); HWND w = CreateWindowA("j", "judge", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 20, 20, 500, 400, 0, 0, 0, 0);
  ID3D11Device *d; ID3D11DeviceContext *x; IDXGISwapChain *s; DXGI_SWAP_CHAIN_DESC sd{}; sd.BufferCount = 2; sd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM; sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; sd.OutputWindow = w; sd.SampleDesc.Count = 1; sd.Windowed = 1; sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
  CK(D3D11CreateDeviceAndSwapChain(0, D3D_DRIVER_TYPE_HARDWARE, 0, 0, 0, 0, D3D11_SDK_VERSION, &sd, &s, &d, 0, &x));
  static uint32_t ref[N]; for (int i = 0; i < N; i++) ref[i] = (uint32_t)mix(key ^ (i + 77)); // the graphics side also starts from the secret
  D3D11_BUFFER_DESC bd{sizeof ref, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, 0, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, 4}; D3D11_SUBRESOURCE_DATA in{ref}; ID3D11Buffer *g, *rb, *cb; CK(d->CreateBuffer(&bd, &in, &g)); ID3D11UnorderedAccessView *u; CK(d->CreateUnorderedAccessView(g, 0, &u));
  bd = {sizeof ref, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, 0, 0}; CK(d->CreateBuffer(&bd, 0, &rb)); bd = {16, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER, 0, 0, 0}; CK(d->CreateBuffer(&bd, 0, &cb));
  ID3DBlob *b, *e = 0; CK(D3DCompile(cs, strlen(cs), 0, 0, 0, "main", "cs_5_0", 0, 0, &b, &e)); ID3D11ComputeShader *sh; CK(d->CreateComputeShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &sh));
  uint32_t f = 0, gbad = 0, n = 0, revealed = 0; ULONGLONG last = GetTickCount64(); HRESULT lp = S_OK;
  for (;;) {
    MSG m; while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&m);
    f++; uint32_t k[4] = {f}; x->UpdateSubresource(cb, 0, 0, k, 0, 0); x->CSSetShader(sh, 0, 0); x->CSSetConstantBuffers(0, 1, &cb); x->CSSetUnorderedAccessViews(0, 1, &u, 0); x->Dispatch(N / 64, 1, 1); for (int i = 0; i < N; i++) ref[i] = ref[i] * 1664525u + 1013904223u + f + i;
    ID3D11Texture2D *t = 0; if (SUCCEEDED(s->GetBuffer(0, __uuidof(ID3D11Texture2D), (void **)&t))) { ID3D11RenderTargetView *r; if (SUCCEEDED(d->CreateRenderTargetView(t, 0, &r))) { float col[4] = {(f % 100) / 100.f, .4f, .7f, 1}; x->ClearRenderTargetView(r, col); r->Release(); } t->Release(); }
    HRESULT pr = s->Present(0, 0); if (pr != lp) { say("Present %08lx at frame %u", pr, f); lp = pr; } if (FAILED(d->GetDeviceRemovedReason())) { say("DEVICE REMOVED"); return 5; }
    Sleep(15); if (GetTickCount64() - last < 1000) continue; last = GetTickCount64();
    x->CopyResource(rb, g); D3D11_MAPPED_SUBRESOURCE q; CK(x->Map(rb, 0, D3D11_MAP_READ, 0, &q)); if (memcmp(q.pData, ref, sizeof ref)) gbad++; x->Unmap(rb, 0);
    sha(h, 64, o); memcpy(h, o, 32); n++; SYSTEMTIME y; GetSystemTime(&y); say("%02d:%02d:%02d n %u frame %u chain %s mem passes %lld bad %lld gfx bad %u", y.wHour, y.wMinute, y.wSecond, n, f, hex(h, 32), passes, bad, gbad);
    if (!revealed && GetFileAttributesA("challenge.txt") != INVALID_FILE_ATTRIBUTES) { revealed = 1; char z[80] = ""; FILE *q2 = fopen("challenge.txt", "r"); fgets(z, 70, q2); fclose(q2); z[strcspn(z, "\r\n")] = 0; say("REVEAL secret %s answer to %s", hex(secret, 32), z); }
  } }
