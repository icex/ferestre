/*
 * A Direct3D 11 window that presents a known number of frames at a known
 * rate, for the frame counter layer under Wine with DXVK.
 *
 *   frames_d3d11.exe [frames] [rate]      rate 0: as fast as it goes
 *
 * Prints the successful presents and the rate of the last 256 by its own
 * clock. Run by tests/run-frames-layer-tests.py --wine.
 */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    int frames = argc > 1 ? atoi(argv[1]) : 600;
    double rate = argc > 2 ? atof(argv[2]) : 60;
    static LONGLONG times[256];
    LARGE_INTEGER frequency, start, t;
    DXGI_SWAP_CHAIN_DESC desc = { 0 };
    IDXGISwapChain *swapchain;
    ID3D11Device *device;
    ID3D11DeviceContext *context;
    ID3D11Texture2D *buffer;
    ID3D11RenderTargetView *view;
    HRESULT hr;
    HWND window;
    int presents = 0;

    window = CreateWindowA("static", "frames", WS_POPUP | WS_VISIBLE, 0, 0, 640, 360, NULL, NULL,
                           NULL, NULL);
    desc.BufferCount = 2;
    desc.BufferDesc.Width = 640;
    desc.BufferDesc.Height = 360;
    desc.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.OutputWindow = window;
    desc.SampleDesc.Count = 1;
    desc.Windowed = TRUE;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    hr = D3D11CreateDeviceAndSwapChain(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0,
                                       D3D11_SDK_VERSION, &desc, &swapchain, &device, NULL,
                                       &context);
    if (FAILED(hr)) {
        printf("no device: %#lx\n", (unsigned long)hr);
        return 3;
    }
    IDXGISwapChain_GetBuffer(swapchain, 0, &IID_ID3D11Texture2D, (void **)&buffer);
    ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)buffer, NULL, &view);
    timeBeginPeriod(1);
    QueryPerformanceFrequency(&frequency);
    QueryPerformanceCounter(&start);
    for (int frame = 0; frame < frames; frame++) {
        float color[4] = { frame % 100 / 100.0f, 0.2f, 0.4f, 1 };
        MSG message;

        while (PeekMessageA(&message, NULL, 0, 0, PM_REMOVE))
            DispatchMessageA(&message);
        if (rate > 0) {
            LONGLONG due = start.QuadPart + (LONGLONG)(frame * (double)frequency.QuadPart / rate);
            for (;;) {
                QueryPerformanceCounter(&t);
                if (t.QuadPart >= due)
                    break;
                Sleep((due - t.QuadPart) * 1000 / frequency.QuadPart > 2 ? 1 : 0);
            }
        }
        ID3D11DeviceContext_OMSetRenderTargets(context, 1, &view, NULL);
        ID3D11DeviceContext_ClearRenderTargetView(context, view, color);
        hr = IDXGISwapChain_Present(swapchain, 0, 0);
        if (hr != S_OK) {
            printf("present %d: %#lx\n", frame, (unsigned long)hr);
            return 3;
        }
        QueryPerformanceCounter(&t);
        times[presents++ % 256] = t.QuadPart;
    }
    /* DXVK presents on its own thread: destroying the swapchain waits. */
    ID3D11RenderTargetView_Release(view);
    ID3D11Texture2D_Release(buffer);
    ID3D11DeviceContext_ClearState(context);
    ID3D11DeviceContext_Flush(context);
    IDXGISwapChain_Release(swapchain);
    ID3D11DeviceContext_Release(context);
    ID3D11Device_Release(device);
    {
        int kept = presents < 256 ? presents : 256;
        LONGLONG span = times[(presents - 1) % 256] - times[(presents - kept) % 256];
        printf("{\"presents\": %d, \"fps\": %.3f}\n", presents,
               (kept - 1) * (double)frequency.QuadPart / span);
    }
    return 0;
}
