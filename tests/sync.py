"""How far sound and picture are apart in a recording of the flashing window. python sync.py video.mp4 cable_delay_ms"""
import subprocess, sys, array
f, cable = sys.argv[1], float(sys.argv[2])
p = subprocess.run(['ffprobe','-v','error','-select_streams','v','-show_entries','packet=pts_time','-of','csv=p=0',f],capture_output=True,text=True).stdout.split()
times = sorted(float(x.strip(',')) for x in p)
g = subprocess.run(['ffmpeg','-v','error','-i',f,'-vf','crop=200:100:in_w-220:in_h-110,scale=1:1','-fps_mode','passthrough','-pix_fmt','gray','-f','rawvideo','-'],capture_output=True).stdout
flash = [times[i] for i in range(1,len(g)) if g[i]>180 and g[i-1]<=180]
a = array.array('h', subprocess.run(['ffmpeg','-v','error','-i',f,'-ac','1','-ar','48000','-f','s16le','-'],capture_output=True).stdout)
tone, last = [], -99999
for i,v in enumerate(a):
    if abs(v) > 3000:
        if i-last > 9600: tone.append(i/48000)
        last = i
d = [min((t-x for t in tone), key=abs)*1000 - cable for x in flash if tone]
d = [x for x in d if abs(x) < 400]
print(f"{len(times)} pictures, {len(flash)} flashes, {len(tone)} tones; sound after picture: mean {sum(d)/max(1,len(d)):.0f} ms, from {min(d):.0f} to {max(d):.0f}")
