using System;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;

static class Native
{
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct SHFILEINFO
    {
        public IntPtr hIcon; public int iIcon; public uint dwAttributes;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string szDisplayName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)] public string szTypeName;
    }

    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int max);
    [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int index);
    [DllImport("user32.dll")] public static extern int SetWindowLong(IntPtr h, int index, int value);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hgt, uint flags);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(POINT p, uint flags);
    [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr mon, int type, out uint x, out uint y);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SHGetFileInfo(string path, uint attr, ref SHFILEINFO info, int size, uint flags);
    [DllImport("shell32.dll")] static extern int SHGetKnownFolderPath([MarshalAs(UnmanagedType.LPStruct)] Guid id, uint flags, IntPtr token, [MarshalAs(UnmanagedType.LPWStr)] out string path);
    [DllImport("user32.dll")] public static extern bool DestroyIcon(IntPtr h);

    public static string ClassName(IntPtr h)
    {
        var s = new StringBuilder(256);
        GetClassName(h, s, s.Capacity);
        return s.ToString();
    }

    public static double ScaleAt(int x, int y)
    {
        uint dx, dy;
        var p = new POINT { X = x, Y = y };
        return GetDpiForMonitor(MonitorFromPoint(p, 2), 0, out dx, out dy) == 0 ? dx / 96.0 : 1;
    }

    // Downloads and Screenshots, wherever the user or OneDrive moved them.
    public static string[] CatchFolders()
    {
        return new[] { "374DE290-123F-4565-9164-39C4925E467B", "B7BEDE81-DF94-4682-A7D8-57A52620B86F" }.Select(id =>
        {
            string path;
            return SHGetKnownFolderPath(new Guid(id), 0, IntPtr.Zero, out path) == 0 ? path : null;
        }).Where(p => p != null).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
    }

    // A small picture of an image file, or null for anything else.
    public static ImageSource Preview(string path)
    {
        if (!new[] { ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp" }.Contains(System.IO.Path.GetExtension(path).ToLowerInvariant())) return null;
        try
        {
            using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            {
                var frame = BitmapFrame.Create(file, BitmapCreateOptions.DelayCreation, BitmapCacheOption.None);
                if ((long)frame.PixelWidth * frame.PixelHeight > 25000000) return null; // too slow to decode on the UI thread
                file.Position = 0;
                var img = new BitmapImage();
                img.BeginInit();
                img.CacheOption = BitmapCacheOption.OnLoad;
                img.StreamSource = file;
                if (frame.PixelWidth > frame.PixelHeight) img.DecodePixelWidth = 64; else img.DecodePixelHeight = 64;
                img.EndInit();
                img.Freeze();
                return img;
            }
        }
        catch (Exception) { return null; } // a broken image or missing codec: the normal icon will do
    }

    public static ImageSource FileIcon(string path)
    {
        var info = new SHFILEINFO();
        SHGetFileInfo(path, 0, ref info, Marshal.SizeOf(info), 0x100); // SHGFI_ICON, large
        if (info.hIcon == IntPtr.Zero) return null;
        try
        {
            var img = Imaging.CreateBitmapSourceFromHIcon(info.hIcon, Int32Rect.Empty, BitmapSizeOptions.FromEmptyOptions());
            img.Freeze();
            return img;
        }
        finally { DestroyIcon(info.hIcon); }
    }
}

// Core Audio. Method order matches the vtable, so unused slots must stay.
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumerator { }

[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator
{
    void EnumAudioEndpoints();
    [PreserveSig] int GetDefaultAudioEndpoint(int flow, int role, out IMMDevice device);
    void GetDevice();
    void RegisterEndpointNotificationCallback(IMMNotificationClient client);
    void UnregisterEndpointNotificationCallback(IMMNotificationClient client);
}

[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice
{
    void Activate(ref Guid iid, int context, IntPtr parameters, [MarshalAs(UnmanagedType.IUnknown)] out object result);
}

[ComImport, Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume
{
    void RegisterControlChangeNotify(IAudioEndpointVolumeCallback callback);
    void UnregisterControlChangeNotify(IAudioEndpointVolumeCallback callback);
    void GetChannelCount();
    void SetMasterVolumeLevel();
    void SetMasterVolumeLevelScalar(float level, IntPtr context);
    void GetMasterVolumeLevel();
    void GetMasterVolumeLevelScalar(out float level);
    void SetChannelVolumeLevel();
    void SetChannelVolumeLevelScalar();
    void GetChannelVolumeLevel();
    void GetChannelVolumeLevelScalar();
    void SetMute([MarshalAs(UnmanagedType.Bool)] bool muted, IntPtr context);
    void GetMute([MarshalAs(UnmanagedType.Bool)] out bool muted);
}

[ComImport, Guid("C02216F6-8C67-4B5B-9D00-D008E73E0064"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioMeterInformation
{
    void GetPeakValue(out float peak);
}

[ComImport, Guid("657804FA-D6AD-4496-8A60-352752AF4F89"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolumeCallback
{
    void OnNotify(IntPtr data);
}

[StructLayout(LayoutKind.Sequential)] struct PropertyKey { public Guid Id; public int Pid; }

[ComImport, Guid("7991EEC9-7E89-4D85-8390-6C703CEC60C0"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMNotificationClient
{
    void OnDeviceStateChanged([MarshalAs(UnmanagedType.LPWStr)] string id, int state);
    void OnDeviceAdded([MarshalAs(UnmanagedType.LPWStr)] string id);
    void OnDeviceRemoved([MarshalAs(UnmanagedType.LPWStr)] string id);
    void OnDefaultDeviceChanged(int flow, int role, [MarshalAs(UnmanagedType.LPWStr)] string id);
    void OnPropertyValueChanged([MarshalAs(UnmanagedType.LPWStr)] string id, PropertyKey key);
}

// Sets the volume, and reports its changes and the live output level of whatever the default speaker is.
class Audio : IAudioEndpointVolumeCallback, IMMNotificationClient
{
    public event Action<double, bool> VolumeChanged = delegate { };
    readonly System.Windows.Threading.Dispatcher ui = System.Windows.Threading.Dispatcher.CurrentDispatcher;
    readonly IMMDeviceEnumerator devices = (IMMDeviceEnumerator)new MMDeviceEnumerator();
    IAudioEndpointVolume volume;
    IAudioMeterInformation meter;

    public Audio()
    {
        devices.RegisterEndpointNotificationCallback(this);
        Attach();
    }

    void Attach()
    {
        try { if (volume != null) volume.UnregisterControlChangeNotify(this); }
        catch (COMException) { } // the old device may already be unplugged
        volume = null; meter = null;
        IMMDevice device;
        if (devices.GetDefaultAudioEndpoint(0, 1, out device) != 0) return; // no speakers
        try
        {
            object o;
            var iid = typeof(IAudioMeterInformation).GUID;
            device.Activate(ref iid, 23, IntPtr.Zero, out o);
            meter = (IAudioMeterInformation)o;
            iid = typeof(IAudioEndpointVolume).GUID;
            device.Activate(ref iid, 23, IntPtr.Zero, out o);
            volume = (IAudioEndpointVolume)o;
            volume.RegisterControlChangeNotify(this);
        }
        catch (COMException) { } // unplugged between the two calls; the next device change re-attaches
    }

    public double Peak()
    {
        float p = 0;
        try { if (meter != null) meter.GetPeakValue(out p); }
        catch (COMException) { }
        return p;
    }

    public bool Read(out double level, out bool muted)
    {
        float l = 0;
        muted = false;
        try
        {
            if (volume != null) { volume.GetMasterVolumeLevelScalar(out l); volume.GetMute(out muted); }
            return volume != null;
        }
        catch (COMException) { return false; }
        finally { level = l; }
    }

    // Unmutes too, like the Windows slider.
    public void Set(double level)
    {
        try
        {
            if (volume == null) return;
            volume.SetMasterVolumeLevelScalar((float)level, IntPtr.Zero);
            volume.SetMute(false, IntPtr.Zero);
        }
        catch (COMException) { }
    }

    public void Close()
    {
        try
        {
            if (volume != null) volume.UnregisterControlChangeNotify(this);
            devices.UnregisterEndpointNotificationCallback(this);
        }
        catch (COMException) { }
    }

    // AUDIO_VOLUME_NOTIFICATION_DATA: GUID, BOOL muted, float level
    void IAudioEndpointVolumeCallback.OnNotify(IntPtr data)
    {
        bool muted = Marshal.ReadInt32(data, 16) != 0;
        double level = BitConverter.ToSingle(BitConverter.GetBytes(Marshal.ReadInt32(data, 20)), 0);
        ui.BeginInvoke(new Action(() => VolumeChanged(level, muted)));
    }

    void IMMNotificationClient.OnDefaultDeviceChanged(int flow, int role, string id)
    {
        if (flow == 0 && role == 1) ui.BeginInvoke(new Action(Attach));
    }
    void IMMNotificationClient.OnDeviceStateChanged(string id, int state) { }
    void IMMNotificationClient.OnDeviceAdded(string id) { }
    void IMMNotificationClient.OnDeviceRemoved(string id) { }
    void IMMNotificationClient.OnPropertyValueChanged(string id, PropertyKey key) { }
}
