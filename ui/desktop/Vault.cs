using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace PulseDB.Studio;

// Generic Credentials are local to the current Windows user. No database
// credentials are stored in the profile JSON or WebView browser storage.
internal static class Vault
{
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Credential
    {
        public uint Flags, Type;
        public string Target;
        public IntPtr Comment;
        public System.Runtime.InteropServices.ComTypes.FILETIME Written;
        public uint Size;
        public IntPtr Blob;
        public uint Persist, Count;
        public IntPtr Attributes, Alias;
        public string Username;
    }

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredWriteW(ref Credential credential, uint flags);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredReadW(string target, uint type, uint flags, out IntPtr credential);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredDeleteW(string target, uint type, uint flags);
    [DllImport("advapi32.dll")]
    static extern void CredFree(IntPtr buffer);

    public static string Key(Connection p)
    {
        var scope = p.Endpoint + "\0" + p.User;
        return $"PulseDB Studio/{p.Id:N}/" + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(scope)));
    }

    public static string? Read(Connection p, bool statusOnly = false)
    {
        if (!CredReadW(Key(p), 1, 0, out var ptr))
        {
            var code = Marshal.GetLastWin32Error();
            if (code == 1168) return null;
            throw new Win32Exception(code);
        }
        try
        {
            if (statusOnly) return "";
            var c = Marshal.PtrToStructure<Credential>(ptr);
            return Marshal.PtrToStringUni(c.Blob, checked((int)c.Size / 2));
        }
        finally { CredFree(ptr); }
    }

    public static void Save(Connection p, string password)
    {
        var c = new Credential { Type = 1, Target = Key(p), Username = p.User, Persist = 2,
            Size = checked((uint)password.Length * 2), Blob = Marshal.StringToCoTaskMemUni(password) };
        try
        {
            if (!CredWriteW(ref c, 0)) throw new Win32Exception(Marshal.GetLastWin32Error());
        }
        finally { Marshal.ZeroFreeCoTaskMemUnicode(c.Blob); }
    }

    public static void Forget(Connection p)
    {
        if (!CredDeleteW(Key(p), 1, 0) && Marshal.GetLastWin32Error() is int code && code != 1168)
            throw new Win32Exception(code);
    }
}
