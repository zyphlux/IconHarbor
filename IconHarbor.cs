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
    public string name, screen;
    public int x, y, id;
}

class Profile
{
    public string layout;
    public Row[] items;
}

class IconHarbor
{
    [DllImport("user32.dll")]
    static extern P SetThreadDpiAwarenessContext(P value);
    [DllImport("shell32.dll")]
    static extern int SHGetNameFromIDList(P id, uint type, [MarshalAs(UnmanagedType.LPWStr)] out string name);
    [DllImport("user32.dll")]
    static extern int GetSystemMetrics(int n);
    [DllImport("user32.dll")]
    static extern bool ClientToScreen(P w, ref Point pt);
    [ComImport, Guid("000214E3-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Window
    {
        void GetWindow(out P w);
    }

    static string root = AppDomain.CurrentDomain.BaseDirectory;
    static JavaScriptSerializer js = new JavaScriptSerializer();
    static Profile[] profiles = File.Exists(root + "positions.json") ? js.Deserialize<Profile[]>(File.ReadAllText(root + "positions.json")) : null;
    static View v;
    static Point step, origin;
    static Dictionary<string, P> ids = new Dictionary<string, P>(StringComparer.OrdinalIgnoreCase);
    static Dictionary<string, Point> live = new Dictionary<string, Point>(StringComparer.OrdinalIgnoreCase);
    static void Read()
    {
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
            Console.WriteLine("origin " + origin + " spacing " + step + " count " + count + " auto " + v.Auto());
        for (int i = 0; i < count; i++)
        {
            P id;
            v.Item(i, out id);
            string path;
            Marshal.ThrowExceptionForHR(SHGetNameFromIDList(id, 0x80028000, out path));
            string name = path.StartsWith("::") ? path : Path.GetFileName(path);
            if (name.StartsWith("::{20D04", StringComparison.OrdinalIgnoreCase))
                name = "此电脑";
            if (name.StartsWith("::{645FF", StringComparison.OrdinalIgnoreCase))
                name = "回收站";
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

    static int Detect(int proto, int count, string model, bool dual)
    {
        if (proto == 2 && count == 1)
            return 3;
        if (proto == 0 && count == 1 && (model == "SAM72F2" || model == "SAM7231"))
            return 4;
        if (proto == 0 && count == 2 && dual)
            return 2;
        return -1;
    }

    static int Mode()
    {
        if (Query(8) != 0)
            return -1;
        var screens = Screen.AllScreens;
        var p = Screen.PrimaryScreen;
        if (p == null)
            return -1;
        string model = Model(p);
        return Detect(Query(16), screens.Length, model, model.StartsWith("SAM77") && p.Bounds.Size == new Size(3840, 2160) && screens.Any(s => !s.Primary && s.Bounds.Right <= 0 && s.Bounds.Width == 1600 && s.Bounds.Height == 2560 && Model(s) == "RTK0000"));
    }

    static string State()
    {
        return Mode() + "|" + String.Join(";", Screen.AllScreens.Select(s => s.WorkingArea.ToString() + s.Primary + Model(s)));
    }

    static string Custom(int m)
    {
        return root + (m == 4 ? "Simulator" : m == 3 ? "Remote" : "Dual") + ".json";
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
        if (m < 2 || Mode() != m || live.Count < 40 || v.Auto() != 1)
            throw new Exception("Wait for the desktop to settle");
        var snap = new Snapshot
        {
            state = Signature(),
            items = live.Select(k => new Row { name = k.Key, x = k.Value.X, y = k.Value.Y }).ToArray()
        };
        string path = Custom(m);
        File.WriteAllText(path + ".tmp", js.Serialize(snap));
        if (File.Exists(path))
            File.Replace(path + ".tmp", path, path + ".bak");
        else
            File.Move(path + ".tmp", path);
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
        if (v.Auto() != 1 || step.X < 40 || step.Y < 40)
            throw new Exception("Check grid or auto arrange");
        var target = new Dictionary<string, Point>();
        var used = new HashSet<Point>();
        var main = Screen.PrimaryScreen.WorkingArea;
        int cols = main.Width / step.X, rows = main.Height / step.Y;
        if (!undo && profiles == null && !File.Exists(Custom(mode)))
        {
            if (apply && state == State())
                Capture(mode);
            return;
        }

        if (!undo && File.Exists(Custom(mode)) && !mCustom(mode))
        {
            if (mode != 3 || profiles == null)
                throw new Exception("Geometry changed. Save manually to adopt it.");
        }

        if (!undo && mCustom(mode))
        {
            var snap = js.Deserialize<Snapshot>(File.ReadAllText(Custom(mode)));
            foreach (var r in snap.items)
                if (live.ContainsKey(r.name))
                    target.Add(r.name, new Point(r.x, r.y));
        }
        else if (mode == 4)
        {
            if (!File.Exists(Custom(4)) && apply && state == State())
                Capture(4);
            else
                Console.WriteLine("Simulator geometry differs, skipped");
            return;
        }
        else if (undo)
        {
            foreach (var r in js.Deserialize<Row[]>(File.ReadAllText(backup)))
                if (live.ContainsKey(r.name))
                    target.Add(r.name, new Point(r.x, r.y));
        }
        else
        {
            var plan = profiles[mode == 2 ? 1 : 3].items.OrderBy(t => t.x).ThenBy(t => t.y).ToArray();
            if (mode == 3 && cols * rows < live.Count)
                throw new Exception("RDP grid too small");
            foreach (var r in plan)
            {
                if (!live.ContainsKey(r.name))
                    continue;
                Rectangle area = mode == 3 || r.screen == "主屏" ? main : Screen.AllScreens.Single(s => !s.Primary).WorkingArea;
                int x = r.x, y = r.y;
                if (mode == 3 && cols >= 7 && rows >= 14)
                    x = Math.Min(x, cols - 1);
                else if (mode == 3)
                {
                    int idx = target.Count;
                    x = idx / rows;
                    y = idx % rows;
                }

                bool leftScreen = area.Left < 0;
                int dx = leftScreen ? 131 : step.X, dy = leftScreen ? 165 : step.Y;
                if (mode == 2 && (step.X != 112 || step.Y != 141))
                    throw new Exception("Grid changed");
                if (x >= area.Width / dx || y >= area.Height / dy)
                    throw new Exception("Grid does not fit");
                Point pt = new Point(area.Left - origin.X + (leftScreen ? 28 : (int)Math.Round(step.X * 0.205)) + dx * x, area.Top - origin.Y + 2 + dy * y);
                if (!used.Add(pt))
                    throw new Exception("Repeated position");
                target.Add(r.name, pt);
            }
        }

        Console.WriteLine("Mode=" + mode + " matched=" + target.Count + " live=" + live.Count);
        if (target.Count < 40 || state != State())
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

        if (!File.Exists(backup) && !File.Exists(Custom(mode)))
            throw new Exception("No backup");
        v.Move(target.Count, target.Keys.Select(k => ids[k]).ToArray(), target.Values.ToArray(), 0x80);
        Thread.Sleep(1200);
        int bad = 0, left = 0;
        foreach (var t in target)
        {
            Point actual;
            v.Pos(ids[t.Key], out actual);
            if (actual.X + origin.X < 0)
                left++;
            if (actual != t.Value)
            {
                if (++bad <= 5)
                    Console.WriteLine("Expected " + t.Value + " actual " + actual);
            }
        }

        Console.WriteLine("Left=" + left + " main=" + (target.Count - left) + " mismatch=" + bad);
        if (!undo && state == State() && !File.Exists(Custom(mode)) && (bad == 0 || mode == 3))
        {
            foreach (var k in target.Keys)
            {
                Point pt;
                v.Pos(ids[k], out pt);
                live[k] = pt;
            }

            Capture(mode);
        }

        if (bad > 0 && mode != 3)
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
        return m == 2 ? "Dual displays" : m == 3 ? "Remote Desktop" : m == 4 ? "Simulator" : "Waiting for displays";
    }

    static volatile bool reset = true;
    static bool paused = false;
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
                return 1;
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

            if (!SafeDelta(moved, missing, added) || live.Count < 40 || live.Values.Distinct().Count() != live.Count)
            {
                stable.Clear();
                if (!warned)
                {
                    tray.ShowBalloonTip(6000, "IconHarbor", "Large or ambiguous change detected. Choose Save Layout Now to keep it.", ToolTipIcon.Info);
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
            foreach (P ptr in ids.Values)
                Marshal.FreeCoTaskMem(ptr);
            ids.Clear();
            live.Clear();
            v = null;
        }
    }

    static void Tick()
    {
        if (paused)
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
        if (m < 2)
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
        if (ticks < (m == 4 ? 10 : 5))
            return;
        ticks = 0;
        tries++;
        if (Child("apply " + m) == 0)
        {
            watching = true;
            cooldown = 0;
            tries = 3;
        }
    }

    static void Manual(string action)
    {
        int m = Mode();
        if (m < 2 || (action == "undo" && m != 2))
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
        if (Detect(0, 1, "SAM774C", false) != -1 || Detect(0, 1, "SAM72F2", false) != 4 || Detect(0, 1, "SAM7231", false) != 4 || Detect(2, 1, "SAM72F2", false) != 3 || Detect(2, 2, "", true) != -1 || Detect(0, 2, "", true) != 2)
            throw new Exception("Mode test failed");
        Log("Self-test passed");
    }

    static void Watch()
    {
        bool first;
        using (var mutex = new Mutex(true, @"Local\IconHarbor", out first))
        {
            if (!first)
                return;
            Application.EnableVisualStyles();
            using (tray = new NotifyIcon())
            {
                var menu = new ContextMenuStrip();
                menu.Items.Add("IconHarbor").Enabled = false;
                menu.Items.Add(new ToolStripSeparator());
                menu.Items.Add("Restore Layout", null, (s, e) => Manual("apply"));
                menu.Items.Add("Save Layout Now", null, (s, e) => Manual("save"));
                var pause = menu.Items.Add("Pause / Resume");
                pause.Click += (s, e) =>
                {
                    paused = !paused;
                    reset = true;
                    tray.Text = paused ? "IconHarbor · Paused" : "IconHarbor · Running";
                };
                if (File.Exists(backup))
                    menu.Items.Add("Restore Pre-install Layout (Dual)", null, (s, e) => Manual("undo"));
                menu.Items.Add(new ToolStripSeparator());
                menu.Items.Add("Open Log", null, (s, e) => Process.Start("notepad.exe", "\"" + log + "\""));
                menu.Items.Add("Exit", null, (s, e) => Application.Exit());
                tray.Icon = SystemIcons.Application;
                tray.Text = "IconHarbor";
                tray.ContextMenuStrip = menu;
                tray.Visible = true;
                Microsoft.Win32.SystemEvents.SessionSwitch += (s, e) =>
                {
                    if (e.Reason == Microsoft.Win32.SessionSwitchReason.ConsoleConnect || e.Reason == Microsoft.Win32.SessionSwitchReason.RemoteConnect || e.Reason == Microsoft.Win32.SessionSwitchReason.ConsoleDisconnect || e.Reason == Microsoft.Win32.SessionSwitchReason.RemoteDisconnect)
                        reset = true;
                };
                Microsoft.Win32.SystemEvents.DisplaySettingsChanged += (s, e) => reset = true;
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
            if (args.Length == 0)
            {
                Watch();
                return 0;
            }

            var buf = new StringWriter();
            Console.SetOut(buf);
            int m = Mode();
            Console.WriteLine(State());
            if (args[0] == "selftest")
            {
                SelfTest();
                return 0;
            }

            if (args[0] == "test")
            {
                if (Detect(0, 1, "SAM774C", false) != -1 || Detect(0, 1, "SAM72F2", false) != 4 || Detect(0, 1, "SAM7231", false) != 4 || Detect(2, 1, "SAM72F2", false) != 3 || Detect(2, 2, "", true) != -1 || Detect(0, 2, "", true) != 2)
                    throw new Exception("Mode test failed");
                Log("Routing tests passed " + State());
                Run(2, false, false);
            }
            else
            {
                if (m < 2 || args.Length != 2 || m.ToString() != args[1])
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
