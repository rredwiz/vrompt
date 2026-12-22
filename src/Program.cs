using QuickRecord;

static class Program
{
    [STAThread]
    static int Main(string[] args)
    {
        try
        {
            switch (args.Length > 0 ? args[0] : "")
            {
                case "session": return Session.Run(Options.From(args));
                case "asr": return SpeechProcess.Run(args[1]);
                case "try": return SpeechClient.Try(args[1], double.Parse(args[2]));
                case "try-picture": return Session.TryPicture(args[1], args[2], double.Parse(args[3]));
                case "copylast": return Session.CopyLast(Options.From(args));
                case "--tray": return Tray.Run(false);
                case "--quit":
                    nint h = Native.FindWindow(Tray.Class, null);
                    if (h != 0) Native.PostMessage(h, Tray.WM_QUIT_APP, 0, 0);
                    return 0;
                default: return Tray.Run(true);
            }
        }
        catch (Exception e) { Log.Write(e.ToString()); return 1; }
    }
}
