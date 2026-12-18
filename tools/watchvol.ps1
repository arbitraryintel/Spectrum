# Read-only: prints the Windows volume of the HS80 headphone output whenever it changes.
# Usage: powershell -NoProfile -File tools\watchvol.ps1 [seconds]
param([int]$Seconds = 45)

$src = @'
using System;
using System.Runtime.InteropServices;

[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumeratorCom { }
[ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator { int EnumAudioEndpoints(int dataFlow, int stateMask, out IMMDeviceCollection devices); }
[ComImport, Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceCollection { int GetCount(out uint count); int Item(uint i, out IMMDevice device); }
[ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice {
    int Activate(ref Guid iid, int ctx, IntPtr p, [MarshalAs(UnmanagedType.IUnknown)] out object o);
    int OpenPropertyStore(int access, out IPropertyStore store);
    int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
}
[ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IPropertyStore { int GetCount(out uint c); int GetAt(uint i, out PROPERTYKEY k); int GetValue(ref PROPERTYKEY k, out PROPVARIANT v); }
[StructLayout(LayoutKind.Sequential)] struct PROPERTYKEY { public Guid fmtid; public uint pid; }
[StructLayout(LayoutKind.Explicit)] struct PROPVARIANT { [FieldOffset(0)] public ushort vt; [FieldOffset(8)] public IntPtr p; }
[ComImport, Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume {
    int RegisterControlChangeNotify(IntPtr n); int UnregisterControlChangeNotify(IntPtr n);
    int GetChannelCount(out uint c);
    int SetMasterVolumeLevel(float db, ref Guid ctx); int SetMasterVolumeLevelScalar(float s, ref Guid ctx);
    int GetMasterVolumeLevel(out float db); int GetMasterVolumeLevelScalar(out float s);
    int SetChannelVolumeLevel(uint ch, float db, ref Guid ctx); int SetChannelVolumeLevelScalar(uint ch, float s, ref Guid ctx);
    int GetChannelVolumeLevel(uint ch, out float db); int GetChannelVolumeLevelScalar(uint ch, out float s);
    int SetMute(bool m, ref Guid ctx); int GetMute(out bool m);
}

public static class WatchVol {
    [DllImport("ole32.dll")] static extern int PropVariantClear(ref PROPVARIANT pv);
    public static void Run(string contains, int seconds) {
        var en = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDeviceCollection col; en.EnumAudioEndpoints(0, 1, out col);
        uint n; col.GetCount(out n);
        IAudioEndpointVolume vol = null; string found = null;
        for (uint i = 0; i < n && vol == null; i++) {
            IMMDevice d; col.Item(i, out d);
            IPropertyStore ps; d.OpenPropertyStore(0, out ps);
            var key = new PROPERTYKEY { fmtid = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"), pid = 14 };
            PROPVARIANT pv; ps.GetValue(ref key, out pv);
            string name = Marshal.PtrToStringUni(pv.p); PropVariantClear(ref pv);
            if (name != null && name.Contains(contains)) {
                Guid iid = typeof(IAudioEndpointVolume).GUID; object o;
                d.Activate(ref iid, 23, IntPtr.Zero, out o);
                vol = (IAudioEndpointVolume)o; found = name;
            }
        }
        if (vol == null) { Console.WriteLine("output not found: " + contains); return; }
        Console.WriteLine("Watching '{0}' for {1} s. Only changes are printed.", found, seconds);
        var sw = System.Diagnostics.Stopwatch.StartNew();
        float lastDb = float.NaN; bool lastMute = false; bool first = true;
        while (sw.Elapsed.TotalSeconds < seconds) {
            float db, sc; bool mute;
            vol.GetMasterVolumeLevel(out db); vol.GetMasterVolumeLevelScalar(out sc); vol.GetMute(out mute);
            if (first || db != lastDb || mute != lastMute) {
                Console.WriteLine("{0,7:F2}s  {1,7:F2} dB  ({2:P0})  mute={3}", sw.Elapsed.TotalSeconds, db, sc, mute);
                lastDb = db; lastMute = mute; first = false;
            }
            System.Threading.Thread.Sleep(50);
        }
        Console.WriteLine("done.");
    }
}
'@
Add-Type -TypeDefinition $src -ErrorAction Stop
[WatchVol]::Run('Headset Earphone', $Seconds)
