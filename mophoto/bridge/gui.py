import json
import os
from pathlib import Path
from queue import Queue, Empty
import threading
from time import strftime, localtime
import tkinter as tk
from tkinter import ttk, messagebox, filedialog
from PIL import ImageTk

from .engine import Bridge, Control, WRITES
from .photos import thumb
from .storage import atomic, encode, parse, require, read_side, sha, versions

BG, CARD, INK, MUTED, MINT = '#111519', '#1d232a', '#f2f5f7', '#a4b3c1', '#8ce1c0'
FONT = 'Microsoft YaHei UI'


class Studio:
    def __init__(self, win, root, exe, config):
        self.win, self.config = win, config
        self.folder, self.exe = tk.StringVar(value=root or ''), tk.StringVar(value=exe)
        self.events, self.busy, self.pending = Queue(), False, []
        self.controls = []
        self.retry = []
        win.title('MoPhoto Bridge')
        win.geometry('1090x725')
        win.minsize(930, 620)
        win.configure(bg=BG)
        win.option_add('*Font', (FONT, 10))
        style = ttk.Style()
        style.theme_use('clam')
        style.configure('TProgressbar', background=MINT, troughcolor=CARD,
                        lightcolor=MINT, darkcolor=MINT, bordercolor=BG)
        bar = self.row(win, pady=14)
        self.label(bar, '◩  MoPhoto', 17, INK, True).pack(side='left')
        self.label(bar, '   BRIDGE    /    本地工作台', 10).pack(side='left')
        self.button(bar, '设置程序', self.choose_exe, side='right')
        self.button(bar, '授权文件夹', self.choose_root, side='right', primary=True)
        self.label(bar, '', 9, MINT, variable=self.folder).pack(side='right', padx=8)
        body = self.row(win, grow=True)
        left = tk.Frame(body, bg=BG, width=375)
        left.pack(side='left', fill='y', padx=(0, 16))
        left.pack_propagate(False)
        heading = self.row(left, padx=0, pady=6)
        self.label(heading, '工作清单', 12, INK, True).pack(side='left')
        self.button(heading, '三种风格对比', self.styles, side='right')
        actions = self.row(left, padx=0)
        for title, fn in [('导入 JSON', self.load), ('添加照片', self.add),
                          ('历史版本', self.history), ('清空', lambda: self.set_plan([]))]:
            self.button(actions, title, fn)
        self.tasks = self.listbox(left, 8)
        self.tasks.bind('<<ListboxSelect>>', self.describe)
        self.note = tk.Text(left, bg=CARD, fg=MUTED, height=6, relief='flat', wrap='char',
                            padx=10, pady=8, font=('Consolas', 10))
        self.note.pack(fill='both', expand=True)
        self.details('请先授权本地目录，再选择「三种风格对比」或导入 JSON。\n\n添加照片会生成快速预览、成片和对比图。点击任务可查看参数。')
        self.label(left, '执行结果', 11, INK, True).pack(anchor='w', pady=(12, 0))
        self.results = self.listbox(left, 5)
        self.results.bind('<<ListboxSelect>>', self.show)
        right = tk.Frame(body, bg=CARD)
        right.pack(side='left', fill='both', expand=True)
        self.stage = tk.Label(right, bg=CARD, fg=MUTED, font=(FONT, 13),
                              text='选择一条任务查看原图\n\n执行后，点击结果查看成片或对比图')
        self.stage.pack(fill='both', expand=True, padx=12, pady=12)
        foot = self.row(win, pady=15)
        self.runbtn = self.button(foot, '确认执行', self.start, primary=True)
        self.pausebtn = self.button(foot, '暂停', self.pause, lock=False)
        self.stopbtn = self.button(foot, '取消', self.stop, lock=False)
        self.button(foot, '查看目录', self.open_root, side='right')
        self.msg = tk.StringVar(value='就绪')
        self.label(foot, '', 10, MINT, variable=self.msg).pack(side='left', padx=8)
        self.progress = ttk.Progressbar(foot, length=155)
        self.progress.pack(side='right', padx=12)
        self.set_busy(False)
        win.report_callback_exception = lambda cls, exc, tb: messagebox.showerror('MoPhoto', str(exc))
        win.protocol('WM_DELETE_WINDOW', self.close)
        win.after(120, self.poll)

    def row(self, parent, grow=False, padx=20, pady=0):
        f = tk.Frame(parent, bg=BG)
        f.pack(fill='both' if grow else 'x', expand=grow, padx=padx, pady=pady)
        return f

    def label(self, parent, text, size, color=MUTED, bold=False, variable=None):
        return tk.Label(parent, text=text, textvariable=variable, bg=BG, fg=color,
                        font=(FONT, size, 'bold' if bold else 'normal'))

    def button(self, parent, title, fn, primary=False, side='left', lock=True):
        b = tk.Button(parent, text=title, relief='flat', bd=0, padx=9, pady=6, command=fn,
                      fg=BG if primary else INK, bg=MINT if primary else '#2c3540',
                      activebackground='#b4f1da', cursor='hand2')
        b.pack(side=side, padx=(0, 5))
        if lock:
            self.controls.append(b)
        return b

    def listbox(self, parent, height):
        box = tk.Listbox(parent, bg=CARD, fg=INK, selectbackground='#34594f',
                         selectforeground=INK, height=height, relief='flat', bd=6,
                         highlightthickness=0, exportselection=False)
        box.pack(fill='x', pady=9)
        return box

    def details(self, text):
        self.note.configure(state='normal')
        self.note.delete('1.0', 'end')
        self.note.insert('end', text)
        self.note.configure(state='disabled')

    def bridge(self):
        return Bridge(self.folder.get(), self.exe.get())

    def persist(self):
        atomic(self.config, encode(dict(root=self.folder.get(), rapidraw=self.exe.get())))

    def choose_root(self):
        name = filedialog.askdirectory(title='授权此文件夹及子目录', mustexist=True)
        if name:
            self.folder.set(str(Bridge(name).album.root))
            self.set_plan([])
            self.persist()

    def choose_exe(self):
        name = filedialog.askopenfilename(filetypes=[('RapidRAW', 'RapidRAW.exe')])
        if name:
            require(Path(name).name.lower() == 'rapidraw.exe', '请选择本机可信 RapidRAW.exe')
            self.exe.set(name)
            self.persist()
            self.details(name)

    def open_root(self):
        os.startfile(str(self.bridge().album.root))

    def load(self):
        a = self.bridge().album
        name = filedialog.askopenfilename(initialdir=a.root, filetypes=[('JSON', '*.json')])
        if name:
            p = a.path(a.rel(Path(name)))
            require(p.suffix.lower() == '.json' and p.stat().st_size <= 1048576, '请选择目录内 JSON')
            plan = parse(p.read_bytes())
            self.set_plan(self.bridge().prepare(plan))

    def pick(self, many=False):
        a = self.bridge().album
        names = filedialog.askopenfilenames(initialdir=a.root, filetypes=[('照片', '*.jpg *.jpeg *.nef')])
        require(many or len(names) <= 1, '请选择一张照片')
        return [a.rel(a.photo(a.rel(Path(name)))) for name in names]

    def add(self):
        tasks = self.pending.copy()
        for name in self.pick(True):
            base = f'MoPhoto/{strftime("%Y%m%d-%H%M%S")}-{len(tasks)+1}-{Path(name).stem}'
            tasks.extend([dict(op='preview', file=name, out=base+'-preview.jpg'),
                          dict(op='export', file=name, out=base+'.jpg'),
                          dict(op='compare', files=[base+'-preview.jpg', base+'.jpg'],
                               labels=['快速预览', 'RapidRAW'], out=base+'-pair.jpg')])
        self.set_plan(tasks)

    def styles(self):
        names = self.pick()
        if not names:
            return
        name = names[0]
        source = Path(__file__).resolve().parents[1] / 'examples/styles.json'
        plan = parse(source.read_bytes())
        from uuid import uuid4
        prefix = f'MoPhoto/{Path(name).stem}-{uuid4().hex[:6]}/'
        revision = sha(read_side(self.bridge().album.side(self.bridge().album.photo(name)))[0])
        for task in plan['tasks']:
            if 'file' in task:
                task['file'] = name
            if task['op'] == 'export':
                task['expected'] = revision
            if 'files' in task:
                task['files'] = [prefix + Path(f).name for f in task['files']]
            task['out'] = prefix + Path(task['out']).name
        self.set_plan(self.pending + self.bridge().prepare(plan))

    def history(self):
        a = self.bridge().album
        names = self.pick()
        if not names:
            return
        p = a.photo(names[0])
        ids = versions(a, p)
        if not ids:
            return messagebox.showinfo('历史版本', '这张照片还没有 Bridge 备份')
        pop = tk.Toplevel(self.win, bg=BG)
        pop.title('选择要恢复的版本')
        pop.geometry('420x335')
        pop.transient(self.win)
        pop.grab_set()
        box = self.listbox(pop, 10)
        for v in ids:
            date = strftime('%Y-%m-%d   %H:%M:%S', localtime(int(v.split('-')[0])/1e9))
            box.insert('end', date+'    '+('此前无参数文件' if 'missing' in v else v.split('-')[-1][:15]))
        box.selection_set(0)
        def queue():
            self.set_plan([dict(op='rollback', file=names[0], version=ids[box.curselection()[0]],
                                expected=sha(read_side(a.side(p))[0]))])
            pop.destroy()
        self.button(pop, '放入待确认清单', queue, True)

    def set_plan(self, tasks):
        if tasks:
            self.bridge().prepare(dict(version=1, tasks=tasks))
        self.pending = tasks
        self.tasks.delete(0, 'end')
        self.results.delete(0, 'end')
        self.stage.configure(image='', text='选择任务查看原图')
        self.details('')
        for i, task in enumerate(tasks, 1):
            self.tasks.insert('end', f"{i:02}   {task['op']}   {task.get('out') or task.get('file', '')}")
        self.msg.set(f'待确认  {len(tasks)} 项')
        self.progress['value'] = 0
        if tasks:
            self.tasks.selection_set(0)
            self.describe()

    def display(self, path):
        if path.suffix.lower() == '.nef':
            self.stage.configure(image='', text='执行后可查看 RAW 渲染预览')
            return
        im = thumb(path, 1300)
        im.thumbnail((max(480, self.stage.winfo_width()-26), max(450, self.stage.winfo_height()-26)))
        self.picture = ImageTk.PhotoImage(im)
        self.stage.configure(image=self.picture, text='')

    def describe(self, event=None):
        if self.tasks.curselection():
            t = self.pending[self.tasks.curselection()[0]]
            self.details(json.dumps(t, ensure_ascii=False, indent=2))
            if 'file' in t:
                self.display(self.bridge().album.photo(t['file']))

    def show(self, event=None):
        if self.results.curselection():
            row = self.last[self.results.curselection()[0]]
            self.details(json.dumps(row, ensure_ascii=False, indent=2)[:50000])
            out = row.get('data', {}).get('out')
            if out:
                self.display(self.bridge().album.photo(out))

    def set_busy(self, busy):
        self.busy = busy
        for b in self.controls:
            b.configure(state='disabled' if busy else 'normal')
        for b in [self.pausebtn, self.stopbtn]:
            b.configure(state='normal' if busy else 'disabled')
        self.pausebtn.configure(text='暂停')

    def start(self):
        if not self.pending or self.busy:
            return
        bridge = self.bridge()
        plan = dict(version=1, tasks=self.pending)
        bridge.prepare(plan)
        writes = [t for t in self.pending if t['op'] in WRITES]
        warn = '\n'.join(t['op']+'  '+t['file'] for t in writes[:6])
        prompt = f"{bridge.album.root}\n{bridge.exe}\n\n执行 {len(self.pending)} 项，其中 {len(writes)} 项修改参数文件。\n{warn}\n已有成片将停止任务。确认执行？"
        if not messagebox.askokcancel('确认本地任务', prompt):
            return
        self.set_busy(True)
        self.control = Control()
        self.results.delete(0, 'end')
        self.progress.configure(maximum=len(self.pending), value=0)

        def work():
            try:
                result = bridge.run(plan, self.control, lambda s: self.events.put(('progress', s)))
                self.events.put(('done', result))
            except Exception as exc:
                self.events.put(('error', str(exc)))
        threading.Thread(target=work, daemon=False).start()

    def poll(self):
        try:
            while True:
                tag, s = self.events.get_nowait()
                if tag == 'progress':
                    self.progress['value'] = s['done']
                    self.msg.set(f"{s['index']} / {s['total']}   {s['op']}")
                elif tag == 'error':
                    self.set_busy(False)
                    self.msg.set('未执行')
                    messagebox.showerror('执行失败', s)
                else:
                    self.set_busy(False)
                    self.last = s['results']
                    for row in self.last:
                        text = row.get('data', {}).get('out') or row['op']
                        self.results.insert('end', ('✓  ' if row['ok'] else '×  ')+text)
                    self.msg.set(f"{s['done']} 项完成" if s['ok'] else '已停止 · 仅保留未完成任务')
                    self.pending = self.pending[s['done']:]
                    self.tasks.delete(0, 'end')
                    for t in self.pending:
                        self.tasks.insert('end', t['op']+'  '+str(t.get('file','')))
                    if self.last:
                        at = next((i for i, r in reversed(list(enumerate(self.last)))
                                   if r['op'] == 'compare' and r['ok']), len(self.last)-1)
                        self.results.selection_set(at)
                        self.results.see(at)
                        self.show()
                    if not s['ok']:
                        self.details(s['error'])
        except Empty:
            pass
        finally:
            self.win.after(120, self.poll)

    def pause(self):
        if self.control.paused.is_set():
            self.control.paused.clear()
            self.pausebtn.configure(text='暂停')
        else:
            self.control.paused.set()
            self.pausebtn.configure(text='继续')
            self.msg.set('将在安全点暂停')

    def stop(self):
        self.control.cancel.set()
        self.msg.set('正在取消')

    def close(self):
        if self.busy:
            self.stop()
        else:
            self.win.destroy()


def launch(root, exe, config):
    win = tk.Tk()
    Studio(win, root, exe, config)
    win.mainloop()
