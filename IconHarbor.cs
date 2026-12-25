using System;
using System.Runtime.InteropServices;
using System.Drawing;
using System.Windows.Forms;
using System.Collections.Generic;
using System.Linq;
using System.IO;
using System.Threading;
using System.Text;
using System.Diagnostics;
using System.Web.Script.Serialization;
using P = System.IntPtr;

[ComImport, Guid("6D5140C1-7436-11CE-8034-00AA006009FA"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface Provider
{
    void QueryService(ref Guid sid, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out Browser b);
}

[ComImport, Guid("000214E2-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface Browser
{
    void GetWindow(out P hwnd);
    void a();
    void b();
    void c();
    void d();
    void e();
    void f();
    void g();
    void h();
    void i();
    void j();
    void k();
    void View([MarshalAs(UnmanagedType.Interface)] out View v);
}

[ComImport, Guid("cde725b0-ccc9-4519-917e-325d72fab4ce"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface View
{
    void a();
    void b();
    void c();
    void Item(int n, out P id);
    void Count(uint flags, out int count);
    void d();
    void e();
    void f();
    void Pos(P id, out Point pt);
    void Spacing(out Point pt);
    void g();
    [PreserveSig]
    int Auto();
    void h();
    void Move(int count, [MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 0)] P[] ids, [MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 0)] Point[] pts, uint flags);
}

class Row
{
    public string name;
    public int x, y;
}

class IconHarbor
{
    [DllImport("user32.dll")]
    static extern P SetThreadDpiAwarenessContext(P value);
    [DllImport("shell32.dll")]
    static extern int SHGetNameFromIDList(P id, uint type, [MarshalAs(UnmanagedType.LPWStr)] out string name);
    [DllImport("user32.dll")]
    static extern int GetSystemMetrics(int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int RegisterWindowMessage(string name);

    // Explorer reloads cached icon positions when it restarts, so treat that as a new setup.
    sealed class ShellWatcher : NativeWindow
    {
        readonly int created = RegisterWindowMessage("TaskbarCreated");
        public ShellWatcher()
        {
            CreateHandle(new CreateParams());
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == created && created != 0)
            {
                reset = true;
                Log("Explorer restarted");
            }

            base.WndProc(ref m);
        }
    }
    [DllImport("user32.dll")]
    static extern bool ClientToScreen(P w, ref Point pt);
    [ComImport, Guid("000214E3-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Window
    {
        void GetWindow(out P w);
    }

    static string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "IconHarbor") + Path.DirectorySeparatorChar;
    static JavaScriptSerializer js = new JavaScriptSerializer();
    static View v;
    static Point step, origin;
    static Dictionary<string, P> ids = new Dictionary<string, P>(StringComparer.OrdinalIgnoreCase);
    static Dictionary<string, Point> live = new Dictionary<string, Point>(StringComparer.OrdinalIgnoreCase);
    static void ClearItems()
    {
        foreach (P ptr in ids.Values)
            Marshal.FreeCoTaskMem(ptr);
        ids.Clear();
        live.Clear();
        v = null;
    }

    static void Read()
    {
        ClearItems();
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("9BA05972-F6A8-11CF-A442-00A0C90A8F39")));
        object loc = 0, empty = null;
        int hwnd;
        Provider p = (Provider)shell.FindWindowSW(ref loc, ref empty, 8, out hwnd, 1);
        Guid sid = new Guid("4C96BE40-915C-11CF-99D3-00AA004AE837"), iid = typeof(Browser).GUID;
        Browser br;
        p.QueryService(ref sid, ref iid, out br);
        br.View(out v);
        P w;
        ((Window)v).GetWindow(out w);
        origin = new Point();
        ClientToScreen(w, ref origin);
        int count;
        v.Count(2, out count);
        v.Spacing(out step);
        if (tray == null)
            Console.WriteLine("Desktop items: " + count);
        for (int i = 0; i < count; i++)
        {
            P id;
            v.Item(i, out id);
            string path;
            int hr = SHGetNameFromIDList(id, 0x80028000, out path);
            if (hr < 0)
            {
                Marshal.FreeCoTaskMem(id);
                Marshal.ThrowExceptionForHR(hr);
            }
            string name = path.StartsWith("::") ? path : Path.GetFileName(path);
            if (name.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase) || name.EndsWith(".url", StringComparison.OrdinalIgnoreCase))
                name = Path.GetFileNameWithoutExtension(name);
            Point pt;
            v.Pos(id, out pt);
            if (ids.ContainsKey(name))
            {
                live.Remove(name);
                Marshal.FreeCoTaskMem(id);
            }
            else
            {
                ids.Add(name, id);
                live.Add(name, pt);
            }
        }
    }

    [DllImport("wtsapi32.dll")]
    static extern bool WTSQuerySessionInformation(P server, int session, int info, out P buffer, out int bytes);
    [DllImport("wtsapi32.dll")]
    static extern void WTSFreeMemory(P buffer);
    static int Query(int type)
    {
        P buf;
        int n;
        if (!WTSQuerySessionInformation(P.Zero, -1, type, out buf, out n))
            return -1;
        try
        {
            return n == 2 ? Marshal.ReadInt16(buf) : Marshal.ReadInt32(buf);
        }
        finally
        {
            WTSFreeMemory(buf);
        }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct DD
    {
        public int size;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
        public string name;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string desc;
        public int flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string id;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string key;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern bool EnumDisplayDevices(string device, int num, ref DD d, int flags);
    static string Model(Screen s)
    {
        DD d = new DD();
        d.size = Marshal.SizeOf(d);
        for (int i = 0; EnumDisplayDevices(s.DeviceName, i, ref d, 0); i++)
            if ((d.flags & 1) != 0 && d.id.Contains("\\"))
                return d.id.Split('\\')[1].ToUpperInvariant();
        return "?";
    }

    // Profiles live in the user's data directory. A missing match is always inert.
    class Rule
    {
        public int Id, Protocol, Count;
        public string Name, Topology, File;
        public string[] Models;
        public bool FirstCapture, GridFallback, AllowUndo;
        public int SettleSeconds = 10;
        public bool Matches(int protocol, int count, string topology, string primary)
        {
            return Protocol == protocol && Count == count && (String.IsNullOrEmpty(Topology) || Topology == topology) && (Models == null || Models.Contains(primary, StringComparer.OrdinalIgnoreCase));
        }
    }

    static List<Rule> rules = new List<Rule>();
    static string settings = root + "profiles.json";
    static void LoadRules()
    {
        if (!File.Exists(settings))
            return;
        var next = js.Deserialize<List<Rule>>(File.ReadAllText(settings));
        if (next == null || next.Any(r => r.Id < 1 || r.Count < 1 || String.IsNullOrWhiteSpace(r.Name) || !System.Text.RegularExpressions.Regex.IsMatch(r.File ?? "", @"^[A-Za-z0-9_-]+$") || new[] { "profiles", "Before", "positions" }.Contains(r.File, StringComparer.OrdinalIgnoreCase)) || next.Select(r => r.Id).Distinct().Count() != next.Count || next.Select(r => r.File).Distinct(StringComparer.OrdinalIgnoreCase).Count() != next.Count)
            throw new Exception("Invalid profile definitions");
        rules = next;
    }

    static Rule Find(int m)
    {
        return rules.Single(r => r.Id == m);
    }

    static string Topology()
    {
        return String.Join(";", Screen.AllScreens.OrderBy(s => s.Bounds.X).ThenBy(s => s.Bounds.Y).Select(s => s.WorkingArea.ToString() + s.Primary + Model(s)));
    }

    static int Mode()
    {
        if (Query(8) != 0 || Screen.PrimaryScreen == null)
            return -1;
        int proto = Query(16);
        if (proto != 0 && proto != 2)
            return -1;
        string geometry = Topology(), primary = Model(Screen.PrimaryScreen);
        var rule = rules.FirstOrDefault(r => r.Matches(proto, Screen.AllScreens.Length, geometry, primary));
        return rule == null ? -1 : rule.Id;
    }

    static string State()
    {
        return Mode() + "|" + Topology();
    }

    static string Custom(int m)
    {
        return root + Find(m).File + ".json";
    }

    static void Register()
    {
        int proto = Query(16), count = Screen.AllScreens.Length;
        string shape = Topology();
        if (Query(8) != 0 || (proto != 0 && proto != 2) || Mode() != -1 || count < 1)
            throw new Exception("Display setup changed");
        var rule = new Rule
        {
            Id = rules.Select(r => r.Id).DefaultIfEmpty(0).Max() + 1,
            Protocol = proto,
            Count = count,
            Topology = shape,
            Name = (proto == 2 ? "RDP" : "Local") + " " + count + " · " + Screen.PrimaryScreen.Bounds.Width + "×" + Screen.PrimaryScreen.Bounds.Height,
            File = "Layout-" + Guid.NewGuid().ToString("N")
        };
        Read();
        rules.Add(rule);
        if (shape != Topology() || Mode() != rule.Id)
            throw new Exception("Display setup changed while saving");
        Capture(rule.Id);
        WriteJson(settings, rules);
    }

    static void WriteJson(string path, object value)
    {
        File.WriteAllText(path + ".tmp", js.Serialize(value));
        if (File.Exists(path))
            File.Replace(path + ".tmp", path, path + ".bak");
        else
            File.Move(path + ".tmp", path);
    }

    class Snapshot
    {
        public string state;
        public Row[] items;
    }

    static string Signature()
    {
        return State() + step.ToString() + origin.ToString();
    }

    static void Capture(int m)
    {
        if (m < 1 || Mode() != m || live.Count == 0 || v.Auto() != 1)
            throw new Exception("Wait for the desktop to settle");
        var snap = new Snapshot
        {
            state = Signature(),
            items = live.Select(k => new Row { name = k.Key, x = k.Value.X, y = k.Value.Y }).ToArray()
        };
        WriteJson(Custom(m), snap);
        if (tray == null)
            Console.WriteLine("Saved " + m + " " + live.Count);
    }

    static string backup = root + "Before.json";
    static void Run(int mode, bool undo, bool apply)
    {
        string state = State();
        if (Mode() != mode || mode < 0)
            throw new Exception("Waiting for expected screens");
        Read();
        if (v.Auto() != 1 || step.X <= 0 || step.Y <= 0)
            throw new Exception("Check grid or auto arrange");
        var target = new Dictionary<string, Point>();
        var used = new HashSet<Point>();
        var main = Screen.PrimaryScreen.WorkingArea;
        int cols = main.Width / step.X, rows = main.Height / step.Y;
        var rule = Find(mode);
        var path = Custom(mode);
        bool saved = File.Exists(path);
        if (undo)
        {
            if (!rule.AllowUndo)
                throw new Exception("Undo unavailable");
            foreach (var r in js.Deserialize<Row[]>(File.ReadAllText(backup)))
                if (live.ContainsKey(r.name))
                    target[r.name] = new Point(r.x, r.y);
        }
        else if (saved && mCustom(mode))
        {
            foreach (var r in js.Deserialize<Snapshot>(File.ReadAllText(path)).items)
                if (live.ContainsKey(r.name))
                    target[r.name] = new Point(r.x, r.y);
        }
        else if (rule.GridFallback && Screen.AllScreens.Length == 1 && File.Exists(path + ".grid"))
        {
            var plan = js.Deserialize<Row[]>(File.ReadAllText(path + ".grid")).OrderBy(t => t.x).ThenBy(t => t.y).ToArray();
            if (cols * rows < live.Count || plan.Length == 0)
                throw new Exception("Insufficient grid space");
            bool fit = plan.Max(r => r.y) < rows && plan.Select(r => new Point(Math.Min(r.x, cols - 1), r.y)).Distinct().Count() == plan.Length;
            foreach (var r in plan)
            {
                if (!live.ContainsKey(r.name))
                    continue;
                int x = fit ? Math.Min(r.x, cols - 1) : target.Count / rows;
                int y = fit ? r.y : target.Count % rows;
                target.Add(r.name, new Point(main.Left - origin.X + (int)Math.Round(step.X * 0.205) + step.X * x, main.Top - origin.Y + 2 + step.Y * y));
            }
        }
        else if (!saved && rule.FirstCapture && state == State())
        {
            if (apply)
                Capture(mode);
            return;
        }
        else
            throw new Exception("Geometry changed or no snapshot. Save Layout Now to adopt it.");
        Console.WriteLine("Mode=" + mode + " matched=" + target.Count + " live=" + live.Count);
        if (target.Count == 0 || state != State())
            throw new Exception("Layout changed or too few matches");
        var diff = target.Keys.Where(k => live[k] != target[k]).ToArray();
        Console.WriteLine("Changes=" + diff.Length);
        if (!apply)
            return;
        if (diff.Length == 0)
        {
            if (!undo && !File.Exists(Custom(mode)))
                Capture(mode);
            return;
        }

        if (!File.Exists(backup) && !File.Exists(Custom(mode)) && !rule.GridFallback)
            throw new Exception("No backup");
        v.Move(target.Count, target.Keys.Select(k => ids[k]).ToArray(), target.Values.ToArray(), 0x80);
        Thread.Sleep(1200);
        int bad = 0;
        foreach (var t in target)
        {
            Point actual;
            v.Pos(ids[t.Key], out actual);
            if (actual != t.Value)
            {
                if (++bad <= 5)
                    Console.WriteLine("Expected " + t.Value + " actual " + actual);
            }
        }

        Console.WriteLine("Position mismatches=" + bad);
        if (!undo && state == State() && !File.Exists(Custom(mode)) && (bad == 0 || rule.GridFallback))
        {
            foreach (var k in target.Keys)
            {
                Point pt;
                v.Pos(ids[k], out pt);
                live[k] = pt;
            }

            Capture(mode);
        }

        if (bad > 0 && !rule.GridFallback)
            throw new Exception("Position mismatch");
    }

    static bool mCustom(int m)
    {
        return File.Exists(Custom(m)) && js.Deserialize<Snapshot>(File.ReadAllText(Custom(m))).state == Signature();
    }

    static string log = root + "IconHarbor.log";
    static void Log(string s)
    {
        try
        {
            if (File.Exists(log) && new FileInfo(log).Length > 300000)
                File.Copy(log, log + ".old", true);
            if (File.Exists(log) && new FileInfo(log).Length > 300000)
                File.WriteAllText(log, "");
            File.AppendAllText(log, DateTime.Now.ToString("s") + " " + s + Environment.NewLine);
        }
        catch
        {
        }
    }

    static string Label(int m)
    {
        if (m < 1)
            return "Unregistered";
        string label = Find(m).Name;
        return label.Substring(0, Math.Min(32, label.Length));
    }

    static volatile bool reset = true;
    static bool paused = false, busy;
    static NotifyIcon tray;
    static string last = "";
    static int ticks, tries;
    static int Child(string cmd)
    {
        var info = new ProcessStartInfo(Application.ExecutablePath, cmd)
        {
            UseShellExecute = false,
            CreateNoWindow = true
        };
        using (var p = Process.Start(info))
        {
            if (!p.WaitForExit(20000))
            {
                try
                {
                    p.Kill();
                }
                catch
                {
                }

                return 1;
            }
            return p.ExitCode;
        }
    }

    // Only learn a layout after a successful restore and three identical observations.
    sealed class Stability
    {
        string candidate;
        int samples;
        public void Clear()
        {
            candidate = null;
            samples = 0;
        }

        public bool Ready(string value)
        {
            if (value != candidate)
            {
                candidate = value;
                samples = 0;
            }

            return ++samples >= 3;
        }
    }

    static Stability stable = new Stability();
    static bool watching;
    static bool warned;
    static int cooldown;
    static bool SafeDelta(int moved, int missing, int added)
    {
        return moved <= 12 && missing <= 12 && added <= 12;
    }

    static void Observe(int m, string state)
    {
        try
        {
            Read();
            if (reset || state != State() || v.Auto() != 1 || !mCustom(m) || Control.MouseButtons != MouseButtons.None)
            {
                stable.Clear();
                return;
            }

            var old = js.Deserialize<Snapshot>(File.ReadAllText(Custom(m)));
            var known = old.items.ToDictionary(i => i.name, i => new Point(i.x, i.y), StringComparer.OrdinalIgnoreCase);
            int moved = live.Count(i => known.ContainsKey(i.Key) && known[i.Key] != i.Value);
            int missing = known.Keys.Count(k => !live.ContainsKey(k));
            int added = live.Keys.Count(k => !known.ContainsKey(k));
            if (moved + added + missing == 0)
            {
                stable.Clear();
                warned = false;
                return;
            }

            if (!SafeDelta(moved, missing, added) || live.Count == 0 || (known.Count >= 3 && (moved + missing) * 2 > known.Count) || live.Values.Distinct().Count() != live.Count)
            {
                stable.Clear();
                if (!warned)
                {
                    tray.ShowBalloonTip(6000, "IconHarbor", "Many icons moved at once. Choose Restore Layout to undo it, or Save Layout Now to keep it.", ToolTipIcon.Info);
                    warned = true;
                }

                return;
            }

            string key = Signature() + js.Serialize(live.OrderBy(k => k.Key).Select(k => new { k.Key, k.Value.X, k.Value.Y }).ToArray());
            if (!stable.Ready(key) || reset || state != State())
                return;
            Capture(m);
            Log("Auto-saved " + Label(m) + " moved=" + moved + " added=" + added + " removed=" + missing);
            stable.Clear();
            warned = false;
        }
        finally
        {
            ClearItems();
        }
    }

    static void Tick()
    {
        if (paused || busy)
            return;
        string s = State();
        if (reset || last != s)
        {
            last = s;
            reset = false;
            ticks = 0;
            tries = 0;
            watching = false;
            warned = false;
            stable.Clear();
            Log("Change " + s);
        }

        int m = Mode();
        tray.Text = "IconHarbor · " + Label(m) + (watching ? " · Auto-save" : "");
        if (m < 1)
            return;
        if (watching)
        {
            if (++cooldown >= 3)
            {
                cooldown = 0;
                Observe(m, s);
            }

            return;
        }

        if (tries >= 3)
            return;
        ticks++;
        if (ticks < Math.Max(1, Find(m).SettleSeconds / 2))
            return;
        ticks = 0;
        tries++;
        int result = Child("apply " + m);
        if (result == 0)
        {
            watching = true;
            cooldown = 0;
            tries = 3;
        }
        else if (tries >= 3 && result == 1)
            tray.ShowBalloonTip(6000, "IconHarbor", "Could not restore " + Label(m) + ". Choose Restore Layout or check the log.", ToolTipIcon.Warning);
    }

    static void Manual(string action)
    {
        busy = true;
        try
        {
            ManualCore(action);
        }
        catch (Exception e)
        {
            Log(e.ToString());
            MessageBox.Show("Could not complete the operation. See IconHarbor.log.", "IconHarbor");
        }
        finally
        {
            busy = false;
        }
    }

    static void ManualCore(string action)
    {
        int m = Mode();
        if (m < 1 && action == "save")
        {
            if (MessageBox.Show("Register this display setup and save its current icon positions?", "IconHarbor", MessageBoxButtons.YesNo) != DialogResult.Yes)
                return;
            if (Child("register") == 0)
            {
                LoadRules();
                reset = true;
                MessageBox.Show("Display setup saved.", "IconHarbor");
            }
            else
                MessageBox.Show("Could not register this setup. Check the log.", "IconHarbor");
            return;
        }

        if (m < 1 || (action == "undo" && !Find(m).AllowUndo))
        {
            MessageBox.Show("Wait for a supported display setup.", "IconHarbor");
            return;
        }

        if (action == "save" && MessageBox.Show("Replace the saved layout for " + Label(m) + "?", "IconHarbor", MessageBoxButtons.YesNo) != DialogResult.Yes)
            return;
        if (action == "undo")
        {
            paused = true;
            tray.Text = "IconHarbor · Paused";
        }

        int result = Child(action + " " + m);
        stable.Clear();
        warned = false;
        watching = result == 0;
        tries = 3;
        cooldown = 0;
        MessageBox.Show(result == 0 ? (action == "save" ? "Layout saved." : action == "undo" ? "Original positions restored. Automation paused." : "Layout restored.") : "Could not complete the operation. See IconHarbor.log.", "IconHarbor");
    }

    static void SelfTest()
    {
        var t = new Stability();
        if (t.Ready("A") || t.Ready("B") || t.Ready("B") || !t.Ready("B"))
            throw new Exception("Debounce");
        t.Clear();
        if (t.Ready("B") || !SafeDelta(1, 0, 1) || SafeDelta(66, 0, 0) || SafeDelta(0, 20, 0) || SafeDelta(0, 0, 20))
            throw new Exception("Guard");
        var rule = new Rule
        {
            Id = 1,
            Count = 3,
            Protocol = 0,
            Topology = "abc"
        };
        if (!rule.Matches(0, 3, "abc", "") || rule.Matches(2, 3, "abc", "") || rule.Matches(0, 2, "abc", "") || rule.Matches(0, 3, "xyz", ""))
            throw new Exception("Routing");
        using (var icon = TrayIcon())
            if (icon.Width < 1)
                throw new Exception("Icon");
        Console.WriteLine("Self-test passed");
    }

    static string StartupLink()
    {
        return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Startup), "IconHarbor.lnk");
    }

    static void SetStartup(ToolStripMenuItem item)
    {
        try
        {
            string file = StartupLink();
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell"));
            dynamic link = shell.CreateShortcut(file);
            if (File.Exists(file))
            {
                if (!String.Equals(link.TargetPath, Application.ExecutablePath, StringComparison.OrdinalIgnoreCase))
                    throw new Exception("Another copy of IconHarbor owns the startup shortcut.");
                File.Delete(file);
            }
            else
            {
                link.TargetPath = Application.ExecutablePath;
                link.WorkingDirectory = AppDomain.CurrentDomain.BaseDirectory;
                link.IconLocation = Application.ExecutablePath + ",0";
                link.Save();
            }
        }
        catch (Exception e)
        {
            MessageBox.Show(e.Message, "IconHarbor");
        }

        item.Checked = File.Exists(StartupLink());
    }

    static Icon TrayIcon()
    {
        int size = Math.Max(16, GetSystemMetrics(49));
        return new Icon(typeof(IconHarbor).Assembly.GetManifestResourceStream("IconHarbor.ico"), size, size);
    }

    static void Watch()
    {
        bool first;
        using (var mutex = new Mutex(true, @"Local\IconHarbor", out first))
        {
            if (!first)
                return;
            Application.EnableVisualStyles();
            using (var logo = TrayIcon())
            using (tray = new NotifyIcon())
            {
                var menu = new ContextMenuStrip();
                menu.Items.Add("IconHarbor").Enabled = false;
                menu.Items.Add(new ToolStripSeparator());
                menu.Items.Add("Restore Layout", null, (s, e) => Manual("apply"));
                menu.Items.Add("Save Layout Now", null, (s, e) => Manual("save"));
                var startup = new ToolStripMenuItem("Start at Sign-in")
                {
                    Checked = File.Exists(StartupLink())
                };
                startup.Click += (s, e) => SetStartup(startup);
                menu.Items.Add(startup);
                var pause = menu.Items.Add("Pause / Resume");
                pause.Click += (s, e) =>
                {
                    paused = !paused;
                    reset = true;
                    tray.Text = paused ? "IconHarbor · Paused" : "IconHarbor · Running";
                };
                if (File.Exists(backup))
                    menu.Items.Add("Restore Pre-install Layout", null, (s, e) => Manual("undo"));
                menu.Items.Add(new ToolStripSeparator());
                menu.Items.Add("Open Profiles Folder", null, (s, e) => Process.Start("explorer.exe", "\"" + root.TrimEnd(Path.DirectorySeparatorChar) + "\""));
                menu.Items.Add("Open Log", null, (s, e) => Process.Start("notepad.exe", "\"" + log + "\""));
                menu.Items.Add("Exit", null, (s, e) => Application.Exit());
                tray.Icon = logo;
                tray.Text = "IconHarbor";
                tray.ContextMenuStrip = menu;
                tray.Visible = true;
                if (rules.Count == 0)
                    tray.ShowBalloonTip(8000, "IconHarbor", "Arrange your icons, then choose Save Layout Now to register this display setup.", ToolTipIcon.Info);
                Microsoft.Win32.SystemEvents.SessionSwitch += (s, e) =>
                {
                    if (e.Reason == Microsoft.Win32.SessionSwitchReason.ConsoleConnect || e.Reason == Microsoft.Win32.SessionSwitchReason.RemoteConnect || e.Reason == Microsoft.Win32.SessionSwitchReason.ConsoleDisconnect || e.Reason == Microsoft.Win32.SessionSwitchReason.RemoteDisconnect)
                        reset = true;
                };
                Microsoft.Win32.SystemEvents.DisplaySettingsChanged += (s, e) => reset = true;
                var shell = new ShellWatcher();
                var timer = new System.Windows.Forms.Timer
                {
                    Interval = 2000
                };
                timer.Tick += (s, e) =>
                {
                    try
                    {
                        Tick();
                    }
                    catch (Exception ex)
                    {
                        stable.Clear();
                        Log(ex.Message);
                    }
                };
                timer.Start();
                Log("Started");
                Application.Run();
                timer.Stop();
                shell.DestroyHandle();
                tray.Visible = false;
            }
        }
    }

    [STAThread]
    static int Main(string[] args)
    {
        try
        {
            SetThreadDpiAwarenessContext(new P(-4));
            Directory.CreateDirectory(root);
            if (args.Length > 0 && args[0] == "selftest")
            {
                SelfTest();
                return 0;
            }

            LoadRules();
            if (args.Length > 0 && args[0] == "register")
            {
                Register();
                return 0;
            }

            if (args.Length == 0)
            {
                Watch();
                return 0;
            }

            var buf = new StringWriter();
            Console.SetOut(buf);
            int m = Mode();
            Console.WriteLine(State());
            if (args[0] == "test")
            {
                if (m < 1)
                    throw new Exception("No matching profile");
                Run(m, false, false);
            }
            else
            {
                if (m < 1 || args.Length != 2 || m.ToString() != args[1])
                    return 2;
                if (args[0] == "save")
                {
                    Read();
                    Capture(m);
                }
                else if (args[0] == "apply" || args[0] == "undo")
                    Run(m, args[0] == "undo", true);
                else
                    return 2;
            }

            Log(buf.ToString().Trim());
            return 0;
        }
        catch (Exception e)
        {
            Log(e.ToString());
            return 1;
        }
    }
}
