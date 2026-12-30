/* For tests/suspend_memory.py --wine: a Windows program with the kinds of memory that
 * games have, which it goes on changing and checking. "pass N" after each round, "BAD ..."
 * for the first thing that is wrong, in the file SAYS.
 *
 *     memory_kinds_win SAYS MB THREADS [d3d11|child NAME] */
#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define PAGE 4096u
#define MB (1u << 20)
static const char *says;
static volatile LONG rounds;

static void say(const char *text) {
    HANDLE file = CreateFileA(says, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_ALWAYS, 0, NULL);
    DWORD done;
    WriteFile(file, text, strlen(text), &done, NULL);
    CloseHandle(file);
}
#define SAY(...) do { char line[300]; snprintf(line, sizeof line, __VA_ARGS__); say(line); } while (0)
#define BAD(...) do { SAY("BAD " __VA_ARGS__); say("\n"); ExitProcess(1); } while (0)
#define MUST(what) do { if (!(what)) BAD("%s: %lu", #what, GetLastError()); } while (0)

static uint32_t mix(uint32_t x) {
    x ^= x >> 16; x *= 0x7feb352d; x ^= x >> 15; x *= 0x846ca68b; x ^= x >> 16;
    return x;
}
static void fill(uint32_t *at, size_t size, uint32_t seed) { for (size_t i = 0; i < size / 4; i++) at[i] = mix(seed + i); }
static void check(const uint32_t *at, size_t size, uint32_t seed, const char *what) {
    for (size_t i = 0; i < size / 4; i++)
        if (at[i] != mix(seed + i)) BAD("%s: %x at %zu, not %x", what, at[i], i, mix(seed + i));
}

/* Counts up what it has in its heap and on its stack, and hands a section on to the
 * other process and back. */
static DWORD WINAPI counts(void *arg) {
    uint32_t number = (uint32_t)(uintptr_t)arg, stack[3000], count = 0;
    HANDLE heap = HeapCreate(0, 0, 0);
    uint32_t *own[64];
    for (int i = 0; i < 64; i++) {
        own[i] = HeapAlloc(heap, 0, 16384);
        fill(own[i], 16384, number + i);
    }
    fill(stack, sizeof stack, number);
    for (;; count++) {
        for (int i = 0; i < 64; i++) {
            check(own[i], 16384, number + i + count, "a heap");
            fill(own[i], 16384, number + i + count + 1);
        }
        check(stack, sizeof stack, number + count, "a stack");
        fill(stack, sizeof stack, number + count + 1);
        uint32_t *new = HeapAlloc(heap, 0, 16384);
        fill(new, 16384, number + count % 64 + count + 1);
        HeapFree(heap, 0, own[count % 64]);
        own[count % 64] = new;
        InterlockedIncrement(&rounds);
        Sleep(number % 7);
    }
}

struct shared { volatile LONG turn; uint32_t words[(4 * MB - 4) / 4]; };

/* One writes, the other looks, in turn. */
static void plays(struct shared *it, HANDLE mine, HANDLE other, int me) {
    for (LONG turn = me;; turn += 2) {
        if (WaitForSingleObject(mine, 120000) != WAIT_OBJECT_0) BAD("the other process does not answer");
        if (it->turn != turn) BAD("a turn is lost: %ld, not %ld", it->turn, turn);
        if (turn) check(it->words, sizeof it->words, turn, "a section");
        fill(it->words, sizeof it->words, turn + 1);
        it->turn = turn + 1;
        SetEvent(other);
        InterlockedIncrement(&rounds);
        Sleep(5);
    }
}
struct player { struct shared *it; HANDLE mine, other; };
static DWORD WINAPI player(void *arg) {
    struct player *it = arg;
    plays(it->it, it->mine, it->other, 0);
    return 0;
}

static ID3D11Device *device;
static ID3D11DeviceContext *context;
#define DRAWN(what) do { HRESULT got = (what); if (FAILED(got)) BAD("%s: %lx", #what, got); } while (0)

/* Direct3D 11: what is on the "card" keeps its content, and drawing goes on. */
static void draw(int first) {
    static ID3D11Buffer *big[8], *back;
    static ID3D11Texture2D *picture, *seen;
    static ID3D11RenderTargetView *view;
    static unsigned frame;
    static uint32_t *content;
    const unsigned size = 16 * MB;
    if (first) {
        D3D_FEATURE_LEVEL level;
        DRAWN(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &device, &level, &context));
        content = malloc(size);
        D3D11_BUFFER_DESC how = {.ByteWidth = size, .BindFlags = D3D11_BIND_VERTEX_BUFFER};
        for (int i = 0; i < 8; i++) {
            fill(content, size, i * 77);
            D3D11_SUBRESOURCE_DATA data = {.pSysMem = content};
            DRAWN(ID3D11Device_CreateBuffer(device, &how, &data, &big[i]));
        }
        how = (D3D11_BUFFER_DESC){.ByteWidth = size, .Usage = D3D11_USAGE_STAGING, .CPUAccessFlags = D3D11_CPU_ACCESS_READ};
        DRAWN(ID3D11Device_CreateBuffer(device, &how, NULL, &back));
        D3D11_TEXTURE2D_DESC like = {.Width = 640, .Height = 360, .MipLevels = 1, .ArraySize = 1,
            .Format = DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc = {1, 0}, .BindFlags = D3D11_BIND_RENDER_TARGET};
        DRAWN(ID3D11Device_CreateTexture2D(device, &like, NULL, &picture));
        DRAWN(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)picture, NULL, &view));
        like.BindFlags = 0; like.Usage = D3D11_USAGE_STAGING; like.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        DRAWN(ID3D11Device_CreateTexture2D(device, &like, NULL, &seen));
    }
    D3D11_MAPPED_SUBRESOURCE map;
    int which = frame / 10 % 8;
    if (frame % 10 == 0) {
        ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)back, (ID3D11Resource *)big[which]);
        DRAWN(ID3D11DeviceContext_Map(context, (ID3D11Resource *)back, 0, D3D11_MAP_READ, 0, &map));
        check(map.pData, size, which * 77, "a buffer on the card");
        ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)back, 0);
    }
    unsigned r = frame % 256, g = frame * 7 % 256;
    const float colour[4] = {r / 255.f, g / 255.f, .2f, 1};
    ID3D11DeviceContext_ClearRenderTargetView(context, view, colour);
    ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)seen, (ID3D11Resource *)picture);
    DRAWN(ID3D11DeviceContext_Map(context, (ID3D11Resource *)seen, 0, D3D11_MAP_READ, 0, &map));
    uint32_t want = r | g << 8 | 51u << 16 | 255u << 24;
    for (unsigned y = 0; y < 360; y++)
        for (unsigned x = 0; x < 640; x++) {
            uint32_t got = *(uint32_t *)((char *)map.pData + y * map.RowPitch + x * 4);
            if (got != want) BAD("a picture: %x, not %x", got, want);
        }
    ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)seen, 0);
    frame++;
}

int main(int count, char **args) {
    if (count < 4) return 2;
    says = args[1];
    size_t size = (size_t)atoi(args[2]) * MB;
    int threads = atoi(args[3]);
    int is_child = count > 5 && !strcmp(args[4], "child"), draws = count > 4 && !strcmp(args[4], "d3d11");
    char name[100], events[2][120];
    snprintf(name, sizeof name, "%s", is_child ? args[5] : "");
    if (!is_child) snprintf(name, sizeof name, "memory-%lu", GetCurrentProcessId());
    HANDLE section = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, sizeof(struct shared), name);
    MUST(section);
    struct shared *shared = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    MUST(shared);
    HANDLE turns[2];
    for (int i = 0; i < 2; i++) {
        snprintf(events[i], sizeof events[i], "%s-%d", name, i);
        turns[i] = CreateEventA(NULL, FALSE, FALSE, events[i]);
    }
    if (is_child) plays(shared, turns[1], turns[0], 1);

    uint32_t *plain = VirtualAlloc(NULL, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    MUST(plain);
    fill(plain, size, 1);
    /* 64 GB of addresses, a page here and there. */
    size_t much = sizeof(void *) == 8 ? (size_t)64 << 30 : 256 * MB;
    char *sparse = VirtualAlloc(NULL, much, MEM_RESERVE, PAGE_NOACCESS);
    MUST(sparse);
    for (int i = 0; i < 64; i++) {
        MUST(VirtualAlloc(sparse + much / 64 * i, PAGE, MEM_COMMIT, PAGE_READWRITE));
        fill((uint32_t *)(sparse + much / 64 * i), PAGE, i);
    }
    static const DWORD accesses[] = {PAGE_NOACCESS, PAGE_READONLY, PAGE_EXECUTE_READ, PAGE_READWRITE | PAGE_GUARD};
    uint32_t *closed[4];
    DWORD old;
    for (int i = 0; i < 4; i++) {
        closed[i] = VirtualAlloc(NULL, MB, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        fill(closed[i], MB, 10 + i);
        MUST(VirtualProtect(closed[i], MB, accesses[i], &old));
    }
    /* What Windows notes changes of. */
    char *watched = VirtualAlloc(NULL, 4 * MB, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE);
    MUST(watched);
    fill((uint32_t *)watched, 4 * MB, 20);
    MUST(!ResetWriteWatch(watched, 4 * MB));
    void *changed[1024];
    /* A file, mapped as a copy, with some pages changed. */
    char path[MAX_PATH];
    snprintf(path, sizeof path, "%s.data", says);
    HANDLE file = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, NULL);
    MUST(file != INVALID_HANDLE_VALUE);
    uint32_t *content = malloc(MB);
    DWORD done;
    fill(content, MB, 30);
    MUST(WriteFile(file, content, MB, &done, NULL));
    HANDLE copy = CreateFileMappingA(file, NULL, PAGE_WRITECOPY, 0, 0, NULL);
    MUST(copy);
    uint32_t *mapped = MapViewOfFile(copy, FILE_MAP_COPY, 0, 0, 0);
    MUST(mapped);
    for (size_t page = 0; page < MB / PAGE; page += 2) memset((char *)mapped + page * PAGE, (int)page % 4, PAGE);

    char command[600];
    snprintf(command, sizeof command, "\"%s\" \"%s\" 0 0 child %s", args[0], says, name);
    STARTUPINFOA start = {.cb = sizeof start};
    PROCESS_INFORMATION child;
    MUST(CreateProcessA(NULL, command, NULL, NULL, FALSE, 0, NULL, NULL, &start, &child));
    struct player game = {shared, turns[0], turns[1]};
    SetEvent(turns[0]);
    CreateThread(NULL, 0, player, &game, 0, NULL);
    for (int i = 0; i < threads; i++) MUST(CreateThread(NULL, 256 << 10, counts, (void *)(uintptr_t)(i * 1000), 0, NULL));
    if (draws) draw(1);
    /* The other one takes a moment to start. */
    for (int i = 0; shared->turn < 4 && i < 120000; i++) Sleep(1);
    if (shared->turn < 4) BAD("the other process does not start");
    say("ready\n");
    for (unsigned pass = 1;; pass++) {
        check(plain, size, 1, "plain memory");
        for (int i = 0; i < 64; i++) check((uint32_t *)(sparse + much / 64 * i), PAGE, i, "sparse memory");
        for (int i = 0; i < 4; i++) {
            MEMORY_BASIC_INFORMATION info;
            MUST(VirtualQuery(closed[i], &info, sizeof info));
            if (info.Protect != accesses[i]) BAD("access %lx, not %lx", info.Protect, accesses[i]);
            MUST(VirtualProtect(closed[i], MB, PAGE_READWRITE, &old));
            check(closed[i], MB, 10 + i, "closed memory");
            MUST(VirtualProtect(closed[i], MB, accesses[i], &old));
        }
        /* Three pages are written, and only those are to be named. */
        volatile char *pages = watched;
        for (int i = 0; i < 3; i++) pages[(pass * 13 + i * 100) % 1024 * PAGE] = pages[(pass * 13 + i * 100) % 1024 * PAGE];
        Sleep(50);
        ULONG_PTR found = 1024;
        DWORD step;
        MUST(!GetWriteWatch(WRITE_WATCH_FLAG_RESET, watched, 4 * MB, changed, &found, &step));
        if (found != 3) BAD("%u pages are said to be written, not 3", (unsigned)found);
        check((uint32_t *)watched, 4 * MB, 20, "watched memory");
        for (size_t page = 0; page < MB / PAGE; page++)
            if (page % 2) {
                for (size_t i = page * 1024; i < page * 1024 + 1024; i++) if (mapped[i] != mix(30 + i)) BAD("a mapped file");
            } else
                for (size_t i = 0; i < PAGE; i++) if (((char *)mapped)[page * PAGE + i] != (char)(page % 4)) BAD("a changed page");
        if (draws) for (int i = 0; i < 20; i++) draw(0);
        LONG before = rounds, turn = shared->turn;
        for (int i = 0; (rounds == before || shared->turn - turn < 2) && i < 60000; i++) Sleep(1);
        if (rounds == before) BAD("the threads stand still");
        if (shared->turn - turn < 2) BAD("the two processes take no turns");
        SAY("pass %u\n", pass);
    }
}
