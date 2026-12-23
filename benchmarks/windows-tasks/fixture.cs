// One harmless window for the Windows task suite, described by a JSON file. It does
// nothing but report, in a second JSON file, what its controls hold, how often each button
// or menu item was used, and what the controls held each time one was. Compiled by the C# compiler that ships with Windows, so
// C# 5 only.
//   fixture.exe <spec.json> <state.json>
using System;
using System.Collections;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;
using System.Windows.Forms;

// Without this, Windows Forms falls back to its accessibility tree of 2005.
[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]

static class Fixture
{
    static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
    static readonly SortedDictionary<string, object> State = new SortedDictionary<string, object>();
    static readonly List<object> Uses = new List<object>();
    static string statePath;
    static string written = "";
    // Reads what the open controls hold. Asked rather than told: Windows sends no change
    // event when a program sets the text of a multi-line box.
    static readonly List<Action> Reads = new List<Action>();

    [STAThread]
    static void Main(string[] args)
    {
        Application.EnableVisualStyles();
        var spec = Json.Deserialize<Dictionary<string, object>>(File.ReadAllText(args[0], Encoding.UTF8));
        statePath = args[1];
        var controls = (IEnumerable)spec["controls"];
        Start(controls);
        var form = Build((string)spec["title"], controls);
        form.StartPosition = FormStartPosition.Manual;
        form.Location = new Point(Convert.ToInt32(spec["left"]), Convert.ToInt32(spec["top"]));
        var timer = new Timer { Interval = 50 };
        timer.Tick += delegate { Report(); };
        form.Shown += delegate { Report(); timer.Start(); };
        Application.Run(form);
    }

    static void Report()
    {
        foreach (var read in Reads) read();
        var now = Json.Serialize(new Dictionary<string, object> { { "state", State }, { "used", Uses } });
        if (now == written) return;
        try
        {
            File.WriteAllText(statePath + ".new", now, new UTF8Encoding(false));
            File.Delete(statePath);
            File.Move(statePath + ".new", statePath);
            written = now;
        }
        catch (IOException) { }
    }

    static object Get(Dictionary<string, object> control, string key)
    {
        object value;
        return control.TryGetValue(key, out value) ? value : null;
    }

    // What every control holds before anything ran, those in unopened dialogs too.
    static void Start(IEnumerable controls)
    {
        foreach (Dictionary<string, object> control in controls)
        {
            foreach (var kind in new[] { "text", "area", "password", "check", "list", "choice" })
                if (control.ContainsKey(kind))
                    State[(string)control[kind]] = Get(control, "value") ?? "";
            if (control.ContainsKey("button")) State[(string)control["button"]] = 0;
            if (control.ContainsKey("menu"))
                foreach (string item in (IEnumerable)control["items"]) State[item] = 0;
            var dialog = Get(control, "dialog") as Dictionary<string, object>;
            if (dialog != null) Start((IEnumerable)dialog["controls"]);
        }
    }

    static Form Build(string title, IEnumerable controls)
    {
        var form = new Form
        {
            Text = title,
            AutoSize = true,
            AutoSizeMode = AutoSizeMode.GrowAndShrink,
            Font = new Font("Segoe UI", 9),
            MaximizeBox = false
        };
        var rows = new TableLayoutPanel { ColumnCount = 2, AutoSize = true, Top = 28, Padding = new Padding(8) };
        var status = new Label { Text = "Ready", AutoSize = true, Margin = new Padding(3, 8, 3, 3) };
        MenuStrip menus = null;
        foreach (Dictionary<string, object> control in controls)
        {
            if (control.ContainsKey("menu"))
            {
                menus = menus ?? new MenuStrip();
                var menu = new ToolStripMenuItem((string)control["menu"]);
                foreach (string item in (IEnumerable)control["items"])
                {
                    var name = item;
                    menu.DropDownItems.Add(name, null, delegate { Used(name, status); });
                }
                menus.Items.Add(menu);
                continue;
            }
            Add(rows, control, form, status);
        }
        rows.Controls.Add(status);
        rows.SetColumnSpan(status, 2);
        form.Controls.Add(rows);
        if (menus != null)
        {
            form.Controls.Add(menus);
            form.MainMenuStrip = menus;
        }
        return form;
    }

    static void Used(string name, Label status)
    {
        foreach (var read in Reads) read();
        var times = (int)State[name] + 1;
        State[name] = times;
        Uses.Add(new Dictionary<string, object> { { "control", name }, { "held", new SortedDictionary<string, object>(State) } });
        status.Text = "Done: " + name + (times > 1 ? ", " + times + " times" : "");
    }

    static void Add(TableLayoutPanel rows, Dictionary<string, object> control, Form form, Label status)
    {
        Control made;
        string name;
        if (control.ContainsKey("label"))
        {
            made = new Label { Text = (string)control["label"], AutoSize = true };
            rows.Controls.Add(made);
            rows.SetColumnSpan(made, 2);
            return;
        }
        if (control.ContainsKey("check"))
        {
            name = (string)control["check"];
            var box = new CheckBox { Text = name, Checked = (bool)State[name], AutoSize = true };
            Reads.Add(delegate { if (!box.IsDisposed) State[name] = box.Checked; });
            rows.Controls.Add(box);
            rows.SetColumnSpan(box, 2);
            return;
        }
        if (control.ContainsKey("button"))
        {
            name = (string)control["button"];
            var button = new Button { Text = name, AutoSize = true };
            var dialog = Get(control, "dialog") as Dictionary<string, object>;
            button.Click += delegate
            {
                Used(name, status);
                // After the click has returned, so the caller is not held while a dialog is open.
                form.BeginInvoke((Action)delegate
                {
                    if (dialog != null)
                        using (var next = Build((string)dialog["title"], (IEnumerable)dialog["controls"]))
                        {
                            next.StartPosition = FormStartPosition.CenterParent;
                            next.ShowDialog(form);
                        }
                    if (form.Modal) form.Close();
                });
            };
            rows.Controls.Add(button);
            rows.SetColumnSpan(button, 2);
            return;
        }
        if (control.ContainsKey("list") || control.ContainsKey("choice"))
        {
            var isList = control.ContainsKey("list");
            name = (string)control[isList ? "list" : "choice"];
            ListControl list = isList ? (ListControl)new ListBox() : new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList };
            var items = isList ? (IList)((ListBox)list).Items : ((ComboBox)list).Items;
            foreach (string option in (IEnumerable)control["options"]) items.Add(option);
            if (isList) list.Height = 15 * items.Count + 8;
            list.SelectedIndex = items.IndexOf(State[name]);
            Reads.Add(delegate { if (!list.IsDisposed) State[name] = list.SelectedIndex < 0 ? "" : items[list.SelectedIndex]; });
            made = list;
        }
        else
        {
            var kind = control.ContainsKey("text") ? "text" : control.ContainsKey("area") ? "area" : "password";
            name = (string)control[kind];
            var box = new TextBox { Text = (string)State[name], UseSystemPasswordChar = kind == "password" };
            if (kind == "area") { box.Multiline = true; box.Height = 60; }
            Reads.Add(delegate { if (!box.IsDisposed) State[name] = box.Text; });
            made = box;
        }
        made.AccessibleName = name;
        made.Width = 220;
        rows.Controls.Add(new Label { Text = name, AutoSize = true, Margin = new Padding(3, 6, 3, 3) });
        rows.Controls.Add(made);
    }
}
