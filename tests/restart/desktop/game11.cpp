#include "common.h"
#include <d3d11.h>
#include <dxgi1_4.h>
int main(int c, char **v)
{
  lg = fopen(c > 1 ? v[1] : "game11.log", "w"); HWND h = window("game11"); ref_init();
  DXGI_SWAP_CHAIN_DESC sd{}; sd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM; sd.SampleDesc.Count = 1; sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; sd.BufferCount = 2; sd.OutputWindow = h; sd.Windowed = TRUE; sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
  ID3D11Device *d; ID3D11DeviceContext *x; IDXGISwapChain *sc; D3D_FEATURE_LEVEL fl; CK(D3D11CreateDeviceAndSwapChain(0, D3D_DRIVER_TYPE_HARDWARE, 0, 0, 0, 0, D3D11_SDK_VERSION, &sd, &sc, &d, &fl, &x)); say("D3D11 device, level %x", fl);
  ID3D11VertexShader *vf, *vq; ID3D11PixelShader *ps, *pq, *pl; ID3D11ComputeShader *cs; auto mk = [&](const char *e, const char *t) { return comp(hlsl, e, t); };
  ID3DBlob *b; b = mk("vs_full", "vs_5_0"); CK(d->CreateVertexShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &vf)); b = mk("vs_quad", "vs_5_0"); CK(d->CreateVertexShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &vq)); b = mk("ps_state", "ps_5_0"); CK(d->CreatePixelShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &ps)); b = mk("ps_quad", "ps_5_0"); CK(d->CreatePixelShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &pq)); b = mk("ps_late", "ps_5_0"); CK(d->CreatePixelShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &pl)); b = mk("cs_buf", "cs_5_0"); CK(d->CreateComputeShader(b->GetBufferPointer(), b->GetBufferSize(), 0, &cs));
  ID3D11Texture2D *st[2], *bt, *bct, *rd, *dep; ID3D11RenderTargetView *rt[2]; ID3D11ShaderResourceView *sr[2], *bs, *bcs; ID3D11DepthStencilView *dv; std::vector<uint32_t> zero(W * W);
  D3D11_TEXTURE2D_DESC td{W, W, 1, 1, DXGI_FORMAT_R32_UINT, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, 0}; D3D11_SUBRESOURCE_DATA in{zero.data(), W * 4, 0};
  for (int i = 0; i < 2; i++) { CK(d->CreateTexture2D(&td, &in, &st[i])); CK(d->CreateRenderTargetView(st[i], 0, &rt[i])); CK(d->CreateShaderResourceView(st[i], 0, &sr[i])); }
  td.BindFlags = D3D11_BIND_SHADER_RESOURCE; td.Usage = D3D11_USAGE_IMMUTABLE; in.pSysMem = base.data(); CK(d->CreateTexture2D(&td, &in, &bt)); CK(d->CreateShaderResourceView(bt, 0, &bs));
  td.Usage = D3D11_USAGE_STAGING; td.BindFlags = 0; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ; CK(d->CreateTexture2D(&td, 0, &rd));
  std::vector<std::vector<uint8_t>> mips; D3D11_SUBRESOURCE_DATA ms[7]; for (int i = 0; i < 7; i++) { mips.push_back(bc1(256 >> i)); } for (int i = 0; i < 7; i++) ms[i] = {mips[i].data(), (UINT)(256 >> i) / 4 * 8, 0};
  td = {256, 256, 7, 1, DXGI_FORMAT_BC1_UNORM, {1, 0}, D3D11_USAGE_IMMUTABLE, D3D11_BIND_SHADER_RESOURCE, 0, 0}; CK(d->CreateTexture2D(&td, ms, &bct)); CK(d->CreateShaderResourceView(bct, 0, &bcs));
  td = {640, 480, 1, 1, DXGI_FORMAT_D32_FLOAT, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_DEPTH_STENCIL, 0, 0}; CK(d->CreateTexture2D(&td, 0, &dep)); CK(d->CreateDepthStencilView(dep, 0, &dv));
  ID3D11Buffer *cb, *sb, *sbr; ID3D11UnorderedAccessView *ua; D3D11_BUFFER_DESC bd{16, D3D11_USAGE_DYNAMIC, D3D11_BIND_CONSTANT_BUFFER, D3D11_CPU_ACCESS_WRITE, 0, 0}; CK(d->CreateBuffer(&bd, 0, &cb));
  bd = {4096, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, 0, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, 4}; in.pSysMem = refb.data(); CK(d->CreateBuffer(&bd, &in, &sb)); D3D11_UNORDERED_ACCESS_VIEW_DESC ud{DXGI_FORMAT_UNKNOWN, D3D11_UAV_DIMENSION_BUFFER}; ud.Buffer = {0, 1024, 0}; CK(d->CreateUnorderedAccessView(sb, &ud, &ua)); bd = {4096, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, 0, 0}; CK(d->CreateBuffer(&bd, 0, &sbr));
  D3D11_SAMPLER_DESC smd{D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE_ADDRESS_WRAP}; smd.MaxLOD = 100; ID3D11SamplerState *sm; CK(d->CreateSamplerState(&smd, &sm));
  ID3D11Texture2D *bb; CK(sc->GetBuffer(0, IID_PPV_ARGS(&bb))); ID3D11RenderTargetView *bbv; CK(d->CreateRenderTargetView(bb, 0, &bbv)); ID3D11Query *oq; D3D11_QUERY_DESC qd{D3D11_QUERY_OCCLUSION, 0}; CK(d->CreateQuery(&qd, &oq));
  D3D11_RASTERIZER_DESC rz{D3D11_FILL_SOLID, D3D11_CULL_NONE}; rz.DepthClipEnable = TRUE; ID3D11RasterizerState *rst; CK(d->CreateRasterizerState(&rz, &rst)); x->RSSetState(rst);
  Meter m; int late = 0; say("the game runs");
  for (uint32_t f = 1;; f++) { pump(); D3D11_MAPPED_SUBRESOURCE mp; CK(x->Map(cb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mp)); ((uint32_t*)mp.pData)[0] = f; ((float*)mp.pData)[1] = f * 0.01f; x->Unmap(cb, 0); x->VSSetConstantBuffers(0, 1, &cb); x->PSSetConstantBuffers(0, 1, &cb); x->CSSetConstantBuffers(0, 1, &cb);
    int s = f & 1; D3D11_VIEWPORT vp{0, 0, W, W, 0, 1}; x->RSSetViewports(1, &vp); ID3D11ShaderResourceView *no[3] = {}; x->PSSetShaderResources(0, 3, no); x->OMSetRenderTargets(1, &rt[s], 0); ID3D11ShaderResourceView *sv[3] = {sr[!s], bs, bcs}; x->PSSetShaderResources(0, 3, sv); x->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST); x->VSSetShader(vf, 0, 0); x->PSSetShader(ps, 0, 0); x->Draw(3, 0);
    x->CSSetUnorderedAccessViews(0, 1, &ua, 0); x->CSSetShader(cs, 0, 0); x->Dispatch(16, 1, 1);
    float col[4] = {0.05f, 0.1f, 0.2f, 1}; vp = {0, 0, 640, 480, 0, 1}; x->RSSetViewports(1, &vp); x->PSSetShaderResources(0, 3, no); x->OMSetRenderTargets(1, &bbv, dv); x->ClearRenderTargetView(bbv, col); x->ClearDepthStencilView(dv, D3D11_CLEAR_DEPTH, 1, 0); sv[0] = sr[s]; x->PSSetShaderResources(0, 3, sv); x->PSSetSamplers(0, 1, &sm); x->VSSetShader(vq, 0, 0);
    if (!late && !(f % 50) && GetFileAttributesA("late") != INVALID_FILE_ATTRIBUTES) { late = 1; say("frame %u: a shader made at the start is used for the first time", f); }
    x->PSSetShader(late ? pl : pq, 0, 0); x->Begin(oq); x->DrawInstanced(6, 3, 0, 0); x->End(oq);
    x->CopyResource(rd, st[s]); x->CopyResource(sbr, sb); HRESULT pr = sc->Present(1, 0); ref_step(f);
    D3D11_MAPPED_SUBRESOURCE a, e; CK(x->Map(rd, 0, D3D11_MAP_READ, 0, &a)); CK(x->Map(sbr, 0, D3D11_MAP_READ, 0, &e)); m.frame((uint32_t*)a.pData, a.RowPitch, (uint32_t*)e.pData, pr, d->GetDeviceRemovedReason()); x->Unmap(rd, 0); x->Unmap(sbr, 0); UINT64 q; while (x->GetData(oq, &q, 8, 0) == S_FALSE) Sleep(0); }
}
