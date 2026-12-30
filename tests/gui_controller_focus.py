#!/usr/bin/env python3
"""Settings mouse hover, controller section focus and one game selection outline."""
import argparse,ctypes,ctypes.util,os,subprocess,tempfile,threading,time,struct,zlib
from pathlib import Path
import gui_smoke as s
from gui_launch import prepare
def png():
    def chunk(kind,data):return struct.pack('>I',len(data))+kind+data+struct.pack('>I',zlib.crc32(kind+data))
    rows=(b'\0'+b'\x20\x40\x80'*600)*900
    return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',600,900,8,2,0,0,0))+chunk(b'IDAT',zlib.compress(rows))+chunk(b'IEND',b'')
from controller_driver import Driver,focus,start_window_manager


def pixel_row(pid,button,dx,dy,width):
    x=ctypes.CDLL(ctypes.util.find_library('X11'));p=ctypes.c_void_p;u=ctypes.c_ulong
    x.XOpenDisplay.argtypes=[ctypes.c_char_p];x.XOpenDisplay.restype=p
    x.XDefaultRootWindow.argtypes=[p];x.XDefaultRootWindow.restype=u
    x.XGetImage.argtypes=[p,u,ctypes.c_int,ctypes.c_int,ctypes.c_uint,ctypes.c_uint,u,ctypes.c_int];x.XGetImage.restype=p
    x.XGetPixel.argtypes=[p,ctypes.c_int,ctypes.c_int];x.XGetPixel.restype=u
    x.XDestroyImage.argtypes=[p];x.XCloseDisplay.argtypes=[p]
    d=x.XOpenDisplay(None)
    try:
        origin=s.window_origin(pid);box=button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
        pixels=x.XGetImage(d,x.XDefaultRootWindow(d),origin[0]+box.x+dx,origin[1]+box.y+dy,width,1,u(-1).value,2)
        if not pixels:raise s.Failure('selection pixels unavailable')
        try:
            return [x.XGetPixel(pixels,index,0)&0xffffff for index in range(width)]
        finally:x.XDestroyImage(pixels)
    finally:x.XCloseDisplay(d)


def outline_bands(pid,button):
    box=button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
    bands=[];inside=False
    for index,color in enumerate(pixel_row(pid,button,-15,box.height//3,45)):
        r,g,b=color>>16,(color>>8)&255,color&255
        green=g>r+35 and g>b+35
        if green and not inside:bands.append(index-15)
        inside=green
    return bands


def check_settings_hover(pid,frame):
    button=s.find_all(frame,role='button',name='Settings')[0]
    box=button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
    origin=s.window_origin(pid)
    s.Atspi.generate_mouse_event(origin[0]+350,origin[1]+80,'abs');time.sleep(.3)
    # Beside its icon.
    normal=pixel_row(pid,button,2,box.height//2,1)[0]
    s.Atspi.generate_mouse_event(origin[0]+box.x+box.width//2,origin[1]+box.y+box.height//2,'abs');time.sleep(.3)
    hovered=pixel_row(pid,button,2,box.height//2,1)[0]
    s.check(normal!=hovered and hovered==0x30343b,'Settings paints the sidebar mouse hover state')
    s.Atspi.generate_mouse_event(origin[0]+350,origin[1]+80,'abs');time.sleep(.3)
    s.check(pixel_row(pid,button,2,box.height//2,1)[0]==normal,'Settings clears its hover state when the pointer leaves')


def open_bar(runtime):
    """What the in-game bar does while it is open over a game. Returns what closes it."""
    folder=Path(runtime)/'ferestre/bar/00000000000000aa';folder.mkdir(parents=True,exist_ok=True)
    file=(folder/'input').open('wb',buffering=0);over=threading.Event()
    def say(paused):
        file.seek(0);file.write(struct.pack('<4sIIIQ40x',b'FBIN',1,paused,0,time.monotonic_ns()))
    def beat():
        while not over.wait(.1):say(1)
        say(0)
    say(1);thread=threading.Thread(target=beat,daemon=True);thread.start()
    return lambda:(over.set(),thread.join())


def main():
    p=argparse.ArgumentParser();p.add_argument('--binary',default='target/debug/ferestre-gui');args=p.parse_args()
    s.Atspi.init();gui=app=wm=None
    with tempfile.TemporaryDirectory(prefix='ferestre-controller-focus-') as tmp:
        h=Path(tmp);ids,_,pad,env=prepare(h,args.binary)
        # Its own: open_bar writes there.
        (h/'run').mkdir(mode=0o700);env['XDG_RUNTIME_DIR']=str(h/'run')
        if theme:=os.environ.get('FERESTRE_TEST_THEME_DIR'):
            (h/'.themes').mkdir();(h/'.themes'/Path(theme).name).symlink_to(theme,target_is_directory=True)
            env['GTK_THEME']=Path(theme).name
        for id in ids:
            image=h/f'cache/ferestre/catalog/images/{id}-cover-600.png';image.parent.mkdir(parents=True,exist_ok=True);image.write_bytes(png())
        try:
            wm=start_window_manager()
            with (h/'gui.log').open('wb') as log:gui=subprocess.Popen([h/'bin/ferestre-gui'],env=env,stdout=log,stderr=log)
            app=s.find_app(gui.pid,time.monotonic()+20)
            def wait(test,what):return s.wait_for(app,test,what,time.monotonic()+20)
            frame=wait(lambda root:next(iter(s.find_all(root,role='frame',name='Ferestre')),None),'window')
            check_settings_hover(gui.pid,frame)
            s.select_in_list(frame,'My Library');driver=Driver(app,pad)
            for fullscreen in (False,True):
                if fullscreen:s.click_named(frame,'Enter fullscreen');wait(lambda r:s.find_all(r,name='Exit fullscreen'),'fullscreen')
                driver.pulse(12);driver.seek('Launch Game 0 · Play');time.sleep(.35)
                bands=outline_bands(gui.pid,focus(app));print('Outline bands',fullscreen,bands,flush=True)
                s.check(len(bands)==1,'one green tile outline in '+('fullscreen' if fullscreen else 'desktop'))
                name=focus(app).get_name()
                s.Atspi.generate_keyboard_event(0xff09,None,s.Atspi.KeySynthType.SYM)
                wait(lambda r:(n:=focus(r)) is not None and 'More actions' in n.get_name(),'keyboard focus enters the separate More control')
                time.sleep(.04)
                # A background redraw may replace the tile at any time.
                # AT-SPI can still list the old one, under the same name.
                def live_bands(root):
                    for tile in s.find_all(root,name=name):
                        try:return [outline_bands(gui.pid,tile)]
                        except s.GLib.GError:continue
                bands=wait(live_bands,'the tile')[0]
                s.check(bands==[],'moving focus inside a card removes its previous outer ring')
                s.click_named(frame,'Refresh library, subscriptions and catalogue')
                for _ in range(20):
                    time.sleep(.1)
                    held=focus(app)
                    if held is not None:s.check('More actions' in held.get_name(),'a redraw keeps the focus on More')
                s.check(held is not None,'More has the focus after the redraw')
            s.click_named(frame,'Exit fullscreen');wait(lambda r:s.find_all(r,name='Enter fullscreen'),'desktop')
            s.select_in_list(frame,'Installed');driver.pulse(12);driver.seek('Install queue')
            driver.press(0,lambda root:s.find_all(root,name='Downloads page'),'open queue from library tabs')
            print('Queue focus:',focus(app).get_name() if focus(app) is not None else None,flush=True)
            wait(lambda root:(n:=focus(root)) is not None and n.get_name()=='Install queue','selected queue tab keeps focus')
            s.check(True,'Install queue selection never leaves focus on Installed')
            # The desktop can put this window in front of a game under its
            # open bar, and the controller is the bar's then.
            close_bar=open_bar(env['XDG_RUNTIME_DIR']);time.sleep(.3)
            for bit in (11,13,14,12,0,9,10):driver.pulse(bit)
            held=focus(app)
            s.check(held is not None and held.get_name()=='Install queue' and s.find_all(app,name='Downloads page'),
                    'the controller does nothing here while the in-game bar is open')
            close_bar();time.sleep(.3)
            # Redraw the queue through a second navigation without accepting a
            # different tab merely because GTK assigned fallback focus to it.
            driver.seek('Installed');driver.press(0,lambda r:s.find_all(r,name='Installed page'),'Installed tab')
            wait(lambda r:(n:=focus(r)) is not None and n.get_name()=='Installed','Installed keeps its own focus')
            s.click_named(frame,'Refresh library, subscriptions and catalogue')
            wait(lambda r:any(n.get_name()=='No activity' for n in s.find_all(r,role='progress bar')),'background refresh finishes')
            wait(lambda r:(n:=focus(r)) is not None and n.get_name()=='Installed','background refresh preserves tab focus')
            driver.seek('Install queue');driver.press(0,lambda r:s.find_all(r,name='Downloads page'),'queue again')
            wait(lambda r:(n:=focus(r)) is not None and n.get_name()=='Install queue','queue focus after repeated switches')
            driver.pulse(3)
            time.sleep(.3)
            driver.press(0,lambda r:s.find_all(r,role='button',name='Done'),'Search from queue opens the keyboard')
            driver.press(1,lambda r:not s.find_all(r,role='button',name='Done'),'cancel queue search')
            driver.seek('Install queue')
            driver.press(0,lambda r:s.find_all(r,name='Downloads page'),'Library opens its queue tab')
            wait(lambda r:(n:=focus(r)) is not None and n.get_name()=='Install queue','new queue page keeps its tab focused')
            s.click_named(frame,'Close');s.check(gui.wait(timeout=10)==0,'focus fixture closes cleanly')
            print('PASS: section selection matches focus and game tiles have one outline',flush=True)
        except Exception:
            print((h/'gui.log').read_text(),flush=True)
            if app is not None:s.dump(app,'controller focus failure')
            raise
        finally:
            pad()
            if gui is not None and gui.poll() is None:gui.terminate();gui.wait(timeout=5)
            if wm is not None:wm.terminate();wm.wait(timeout=5)
if __name__=='__main__':main()
