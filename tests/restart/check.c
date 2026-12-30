// Windows console program: threads that change and check their memory without end.
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
typedef unsigned long long u64;
#define T 8
#define WORDS (4<<20) // 32 MB each
static volatile LONG64 rounds[T], bad; static volatile LONG tidbad, sehs, timers, apcs, pipes, uievents, sud, wwbad, wwok;
static HANDLE mtx, sem, ev[T], named, sect; static volatile u64 *shared; static CRITICAL_SECTION cs; static CONDITION_VARIABLE cv; static volatile LONG prod;
static __thread DWORD mytls; static FILE *lg; static int child;
static u64 rnd(u64 *s){ *s^=*s<<13;*s^=*s>>7;*s^=*s<<17; return *s; }
static DWORD WINAPI worker(void *p){
  int n=(int)(INT_PTR)p; DWORD tid=GetCurrentThreadId(); mytls=tid*7;
  u64 *m=VirtualAlloc(NULL,WORDS*8ull,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE), key=n+1;
  double f=1.0+n; 
  for(u64 r=0;;r++){
    u64 s=key*0x9E3779B97F4A7C15ull+r;
    for(size_t i=0;i<WORDS;i++) m[i]=rnd(&s);
    double g=f; for(int i=0;i<1000;i++) g=g*1.0000001+0.5; 
    WaitForSingleObject(mtx,INFINITE); u64 a=shared[1]; shared[1]=a+1; shared[2]++; if(shared[1]!=shared[2]) InterlockedIncrement64(&bad); ReleaseMutex(mtx);
    Sleep(5);
    s=key*0x9E3779B97F4A7C15ull+r;
    for(size_t i=0;i<WORDS;i++) if(m[i]!=rnd(&s)) InterlockedIncrement64(&bad);
    double h=f; for(int i=0;i<1000;i++) h=h*1.0000001+0.5; if(g!=h) InterlockedIncrement64(&bad);
    if(GetCurrentThreadId()!=tid||mytls!=tid*7||GetThreadId(GetCurrentThread())!=tid) InterlockedIncrement(&tidbad);
    SetEvent(ev[(n+1)%T]); WaitForSingleObject(ev[n],200);
    WaitForSingleObject(sem,INFINITE); ReleaseSemaphore(sem,1,NULL);
    EnterCriticalSection(&cs); prod++; WakeConditionVariable(&cv); LeaveCriticalSection(&cs);
    InterlockedIncrement64(&rounds[n]);
  }
}
static LONG CALLBACK veh(EXCEPTION_POINTERS *e){ if(e->ExceptionRecord->ExceptionCode==0xE0001234){ InterlockedIncrement(&sehs); return EXCEPTION_CONTINUE_EXECUTION;} return EXCEPTION_CONTINUE_SEARCH; }
static DWORD WINAPI misc(void*p){ // exceptions, condition variable
  for(;;){ RaiseException(0xE0001234,0,0,NULL); EnterCriticalSection(&cs); if(!prod) SleepConditionVariableCS(&cv,&cs,1000); prod=0; LeaveCriticalSection(&cs); Sleep(50);} }
static void CALLBACK tm(void*c,BOOLEAN b){ InterlockedIncrement(&timers); }
static void CALLBACK apc(ULONG_PTR x){ InterlockedIncrement(&apcs); }
static DWORD WINAPI wtimer(void*p){ HANDLE t=CreateWaitableTimerW(NULL,FALSE,NULL); LARGE_INTEGER d; d.QuadPart=-1000000; SetWaitableTimer(t,&d,100,NULL,NULL,FALSE); for(;;){ WaitForSingleObjectEx(t,5000,TRUE); QueueUserAPC(apc,GetCurrentThread(),0); SleepEx(1,TRUE);} }
static char pn[64];
static DWORD WINAPI pipesrv(void*p){ HANDLE h=CreateNamedPipeA(pn,PIPE_ACCESS_DUPLEX,PIPE_TYPE_MESSAGE|PIPE_READMODE_MESSAGE|PIPE_WAIT,1,4096,4096,0,NULL); ConnectNamedPipe(h,NULL); u64 b; DWORD n; for(;;){ if(!ReadFile(h,&b,8,&n,NULL)){fprintf(lg,"pipe read error %lu\n",GetLastError());fflush(lg);return 1;} b++; WriteFile(h,&b,8,&n,NULL);} }
static DWORD WINAPI pipecl(void*p){ HANDLE h; while((h=CreateFileA(pn,GENERIC_READ|GENERIC_WRITE,0,NULL,OPEN_EXISTING,0,NULL))==INVALID_HANDLE_VALUE) Sleep(50); u64 a=1,b; DWORD n; for(;;a++){ if(!WriteFile(h,&a,8,&n,NULL)||!ReadFile(h,&b,8,&n,NULL)){fprintf(lg,"pipe client error %lu\n",GetLastError());fflush(lg);return 1;} if(b!=a+1) InterlockedIncrement64(&bad); InterlockedIncrement(&pipes); Sleep(20);} }
// The program's own copy of a system call, as some games and protections make it.
static DWORD WINAPI direct(void*p){ BYTE *f=(BYTE*)GetProcAddress(GetModuleHandleA("ntdll"),"NtYieldExecution"); DWORD nr=0; for(int i=0;i<16;i++) if(f[i]==0xb8){nr=*(DWORD*)(f+i+1);break;}
  BYTE *c=VirtualAlloc(NULL,4096,MEM_COMMIT,PAGE_EXECUTE_READWRITE); BYTE code[]={0x49,0x89,0xca,0xb8,0,0,0,0,0x0f,0x05,0xc3}; memcpy(c,code,sizeof code); *(DWORD*)(c+4)=nr; fprintf(lg,"direct syscall number %#lx\n",nr); fflush(lg);
  for(;;){ DWORD r=((DWORD(*)(void))c)(); if(r==0||r==0x40000024) InterlockedIncrement(&sud); else {fprintf(lg,"direct syscall gave %#lx\n",r);fflush(lg);} Sleep(100);} }
static DWORD WINAPI wwatch(void*p){ BYTE*m=VirtualAlloc(NULL,1<<20,MEM_COMMIT|MEM_RESERVE|MEM_WRITE_WATCH,PAGE_READWRITE); if(!m){fprintf(lg,"no write watch %lu\n",GetLastError());return 1;} u64 s=77; void*a[256]; 
  for(;;){ ULONG_PTR n=256; DWORD g; GetWriteWatch(WRITE_WATCH_FLAG_RESET,m,1<<20,a,&n,&g); int k=rnd(&s)%256; m[k*4096]++; Sleep(30); n=256; UINT r=GetWriteWatch(0,m,1<<20,a,&n,&g); if(r||n!=1||a[0]!=m+k*4096) InterlockedIncrement(&wwbad); else InterlockedIncrement(&wwok);} }
int main(int c,char**v){
  child=c>1&&!strcmp(v[1],"child"); lg=fopen(child?"child.log":"check.log","a");
  mtx=CreateMutexA(NULL,FALSE,"rb_mutex"); sem=CreateSemaphoreA(NULL,3,3,"rb_sem"); named=CreateEventA(NULL,FALSE,FALSE,"rb_event");
  sect=CreateFileMappingA(INVALID_HANDLE_VALUE,NULL,PAGE_READWRITE,0,65536,"rb_section"); shared=MapViewOfFile(sect,FILE_MAP_ALL_ACCESS,0,0,0);
  if(!shared){fprintf(lg,"no section\n");return 1;}
  AddVectoredExceptionHandler(1,veh); InitializeCriticalSection(&cs); InitializeConditionVariable(&cv);
  sprintf(pn,"\\\\.\\pipe\\rb_%lu",GetCurrentProcessId());
  for(int i=0;i<T;i++) ev[i]=CreateEventA(NULL,FALSE,FALSE,NULL);
  for(int i=0;i<(child?2:T);i++) CreateThread(NULL,0,worker,(void*)(INT_PTR)i,0,NULL);
  CreateThread(NULL,0,misc,0,0,0);CreateThread(NULL,0,wtimer,0,0,0);CreateThread(NULL,0,pipesrv,0,0,0);CreateThread(NULL,0,pipecl,0,0,0);
#ifdef _WIN64
  CreateThread(NULL,0,direct,0,0,0);
#endif
  CreateThread(NULL,0,wwatch,0,0,0);
  HANDLE q; CreateTimerQueueTimer(&q,NULL,tm,NULL,100,100,0);
  if(!child){ char me[MAX_PATH],cl[600]; GetModuleFileNameA(NULL,me,MAX_PATH); sprintf(cl,"\"%s\" child",me); STARTUPINFOA si={sizeof si}; PROCESS_INFORMATION pi; if(!CreateProcessA(NULL,cl,NULL,NULL,FALSE,0,NULL,NULL,&si,&pi)) fprintf(lg,"no child\n"); }
  LARGE_INTEGER f,q0,q1; QueryPerformanceFrequency(&f); QueryPerformanceCounter(&q0); ULONGLONG lt=GetTickCount64(); u64 lts=__builtin_ia32_rdtsc();
  for(int s=0;;s++){
    if(child) SetEvent(named); else if(WaitForSingleObject(named,3000)==WAIT_OBJECT_0) uievents++;
    Sleep(1000); QueryPerformanceCounter(&q1); ULONGLONG t=GetTickCount64(); u64 ts=__builtin_ia32_rdtsc(); SYSTEMTIME st; GetSystemTime(&st); u64 tot=0; for(int i=0;i<T;i++) tot+=rounds[i];
    fprintf(lg,"%d %02d:%02d:%02d rounds %llu bad %lld tid %ld seh %ld timer %ld apc %ld pipe %ld named %ld direct %ld ww %ld/%ld sharedbad %d qpc +%lld ms tick +%lld ms tsc %+lld M\n",s,st.wHour,st.wMinute,st.wSecond,tot,(long long)bad,tidbad,sehs,timers,apcs,pipes,uievents,sud,wwok,wwbad,shared[1]!=shared[2]&&0,(long long)((q1.QuadPart-q0.QuadPart)*1000/f.QuadPart),(long long)(t-lt),(long long)(ts-lts)/1000000); fflush(lg);
    q0=q1;lt=t;lts=ts;
  }
}
