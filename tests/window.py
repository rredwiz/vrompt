"""A window of our own, out of sight, to be recorded. It counts, and grows after 6 s. Prints its number. python window.py seconds"""
import ctypes, sys, tkinter as tk
r = tk.Tk(); r.overrideredirect(True); r.geometry('800x500+-7000+200')
l = tk.Label(r, font=('Segoe UI', 60), bg='#204060', fg='white'); l.pack(fill='both', expand=True)
n = 0
def step():
    global n
    n += 1; l.config(text=f'only me\n{n/10:.1f}'); r.after(100, step)
step(); r.after(6000, lambda: r.geometry('1100x500+-7000+200')); r.after(int(float(sys.argv[1]) * 1000), r.destroy)
r.update(); print(ctypes.windll.user32.GetAncestor(r.winfo_id(), 2), flush=True); r.mainloop()
