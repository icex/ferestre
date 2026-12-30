// A window without graphics card: draws with GDI, takes keys, plays a tone, reads controllers. Logs once a second.
#include <windows.h>
#include <mmsystem.h>
#include <xinput.h>
#include <stdio.h>
#include <math.h>
static FILE*lg; static volatile LONG frames,keys,clicks,played,auderr,opens; static volatile LONG padstate=-1,padpackets,padlx; static char last;
static LRESULT CALLBACK wp(HWND h,UINT m,WPARAM w,LPARAM l){ switch(m){
 case WM_TIMER: frames++; InvalidateRect(h,NULL,TRUE); return 0;
 case WM_KEYDOWN: keys++; last=(char)w; return 0; case WM_LBUTTONDOWN: clicks++; return 0;
 case WM_PAINT:{ PAINTSTRUCT p; HDC d=BeginPaint(h,&p); char t[200]; RECT r={10,10,390,120}; sprintf(t,"frame %ld\nkeys %ld last %c\nclicks %ld\nsound %ld",frames,keys,last?last:'-',clicks,played); DrawTextA(d,t,-1,&r,0); HBRUSH b=CreateSolidBrush(RGB(200,40,40)); RECT q={10+(frames*4)%340,150,50+(frames*4)%340,190}; FillRect(d,&q,b); DeleteObject(b); EndPaint(h,&p); return 0; }
 case WM_CLOSE: fprintf(lg,"asked to close\n"); fflush(lg); DestroyWindow(h); return 0;
 case WM_DESTROY: PostQuitMessage(0); return 0; } return DefWindowProcA(h,m,w,l); }
static DWORD WINAPI snd(void*x){ WAVEFORMATEX f={WAVE_FORMAT_PCM,2,48000,192000,4,16,0}; static short b[4][4800*2]; WAVEHDR h[4]; for(int i=0;i<4;i++) for(int j=0;j<4800;j++) b[i][2*j]=b[i][2*j+1]=(short)(8000*sin((i*4800+j)*2*M_PI*440/48000));
 for(;;){ HWAVEOUT w; HANDLE e=CreateEventA(0,0,0,0); MMRESULT r=waveOutOpen(&w,WAVE_MAPPER,&f,(DWORD_PTR)e,0,CALLBACK_EVENT); if(r){auderr=r;Sleep(1000);continue;} opens++; memset(h,0,sizeof h); for(int i=0;i<4;i++){h[i].lpData=(char*)b[i];h[i].dwBufferLength=sizeof b[i];waveOutPrepareHeader(w,&h[i],sizeof h[i]);r|=waveOutWrite(w,&h[i],sizeof h[i]);}
  for(int i=0;!r;i=(i+1)&3){ int t=0; while(!(h[i].dwFlags&WHDR_DONE)&&t++<30) WaitForSingleObject(e,100); if(!(h[i].dwFlags&WHDR_DONE)){fprintf(lg,"sound stands still\n");fflush(lg);r=999;break;} played++; r=waveOutWrite(w,&h[i],sizeof h[i]); } auderr=r; waveOutReset(w); waveOutClose(w); Sleep(500);} }
static DWORD WINAPI pad(void*x){ for(;;Sleep(20)){ XINPUT_STATE s; DWORD r=XInputGetState(0,&s); padstate=r; if(!r){padpackets=s.dwPacketNumber;padlx=s.Gamepad.sThumbLX;} } }
int main(){ lg=fopen("win.log","a"); WNDCLASSA c={0}; c.lpfnWndProc=wp;c.lpszClassName="rb";c.hbrBackground=(HBRUSH)(COLOR_WINDOW+1);c.hCursor=LoadCursor(0,IDC_ARROW); RegisterClassA(&c);
 HWND h=CreateWindowA("rb","reboot test",WS_OVERLAPPEDWINDOW|WS_VISIBLE,50,50,420,260,0,0,0,0); SetTimer(h,1,33,NULL); if(!getenv("NOSND")) CreateThread(0,0,snd,0,0,0); CreateThread(0,0,pad,0,0,0);
 ULONGLONG t0=GetTickCount64(); MSG m; while(GetMessageA(&m,0,0,0)>0){ TranslateMessage(&m); DispatchMessageA(&m); if(GetTickCount64()-t0>=1000){ SYSTEMTIME s; GetSystemTime(&s); fprintf(lg,"%02d:%02d:%02d window %d frames %ld keys %ld %c clicks %ld sound %ld (opened %ld, error %ld) pad %ld packets %ld x %ld +%lld ms\n",s.wHour,s.wMinute,s.wSecond,IsWindow(h),frames,keys,last?last:'-',clicks,played,opens,auderr,padstate,padpackets,padlx,GetTickCount64()-t0); fflush(lg); t0=GetTickCount64(); } } fprintf(lg,"end\n"); fclose(lg); return 0; }
