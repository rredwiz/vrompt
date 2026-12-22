using SharpGen.Runtime;
using Vortice;
using Vortice.Direct2D1;
using Vortice.Direct3D11;
using Vortice.DirectWrite;
using Vortice.DXGI;
using Vortice.Mathematics;

namespace QuickRecord;

/// <summary>
/// The running time in the bottom left corner of the video, the same clock as in the text. Only that corner is ever touched:
/// a clean copy of it is kept, so a new second can be written although nothing else on the screen changed.
/// </summary>
sealed class Stamp : IDisposable
{
    readonly ID3D11DeviceContext ctx;
    readonly ID3D11Texture2D desk, clean;
    readonly Box corner;
    readonly ID2D1DeviceContext d2d;
    readonly ID2D1Bitmap1 target;
    readonly ID2D1SolidColorBrush back, front;
    readonly IDWriteFactory dwrite;
    readonly IDWriteTextFormat font;
    readonly float x, bottom, em;
    IDWriteTextLayout? text;
    int second = -1;

    /// <summary>x, y, w, h: the part of the desktop that is recorded.</summary>
    public Stamp(ID3D11Device device, ID3D11DeviceContext ctx, ID3D11Texture2D desk, int x, int y, int w, int h)
    {
        this.ctx = ctx; this.desk = desk;
        em = Math.Max(10, h * 0.02f);   // 22 at 1080
        this.x = x + MathF.Round(em * 0.6f); bottom = y + h - MathF.Round(em * 0.6f);
        corner = new Box(x, Math.Max(y, (int)(y + h - em * 3)), 0, Math.Min(x + w, (int)(x + em * 8)), y + h, 1);
        clean = device.CreateTexture2D(new Texture2DDescription(Format.B8G8R8A8_UNorm, (uint)corner.Width, (uint)corner.Height, 1, 1, BindFlags.ShaderResource));
        using var dxgi = device.QueryInterface<IDXGIDevice>();
        using var d = D2D1.D2D1CreateDevice(dxgi, null);
        d2d = d.CreateDeviceContext(DeviceContextOptions.None);
        using var s = desk.QueryInterface<IDXGISurface>();
        target = d2d.CreateBitmapFromDxgiSurface(s, new BitmapProperties1(new Vortice.DCommon.PixelFormat(Format.B8G8R8A8_UNorm, Vortice.DCommon.AlphaMode.Ignore), 96, 96, BitmapOptions.Target | BitmapOptions.CannotDraw));
        d2d.Target = target;
        d2d.TextAntialiasMode = Vortice.Direct2D1.TextAntialiasMode.Grayscale;
        back = d2d.CreateSolidColorBrush(new Color4(0, 0, 0, 0.55f));
        front = d2d.CreateSolidColorBrush(new Color4(1, 1, 1, 0.95f));
        dwrite = DWrite.DWriteCreateFactory<IDWriteFactory>(Vortice.DirectWrite.FactoryType.Shared);
        font = dwrite.CreateTextFormat("Segoe UI Variable Text", FontWeight.SemiBold, FontStyle.Normal, em);
    }

    /// <summary>Is it time for a new second?</summary>
    public bool Due(double seconds) => (int)seconds != second;

    /// <summary>fresh: the desktop picture was just replaced and has no time on it yet.</summary>
    public void Draw(double seconds, bool fresh)
    {
        if (fresh) ctx.CopySubresourceRegion(clean, 0, 0, 0, 0, desk, 0, corner);
        else ctx.CopySubresourceRegion(desk, 0, (uint)corner.Left, (uint)corner.Top, 0, clean, 0, null);
        if (text == null || Due(seconds))
        {
            second = (int)seconds;
            text?.Dispose();
            string s = Pill.Clock(seconds);
            text = dwrite.CreateTextLayout(s, font, 1000, 1000);
            // Figures of one width, so the box stands still.
            using var figures = dwrite.CreateTypography();
            figures.AddFontFeature(new FontFeature { NameTag = FontFeatureTag.TabularFigures, Parameter = 1 });
            text.SetTypography(figures, new TextRange { StartPosition = 0, Length = (uint)s.Length });
        }
        var m = text.Metrics;
        float pad = MathF.Round(em * 0.35f), high = MathF.Ceiling(m.Height), top = bottom - high;
        d2d.BeginDraw();
        d2d.FillRoundedRectangle(new RoundedRectangle(new System.Drawing.RectangleF(x, top, MathF.Ceiling(m.WidthIncludingTrailingWhitespace) + 2 * pad, high), em * 0.3f, em * 0.3f), back);
        d2d.DrawTextLayout(new(x + pad, top), text, front, DrawTextOptions.None);
        d2d.EndDraw();
    }

    public void Dispose() { text?.Dispose(); d2d.Target = null; target.Dispose(); back.Dispose(); front.Dispose(); font.Dispose(); dwrite.Dispose(); d2d.Dispose(); clean.Dispose(); }
}
