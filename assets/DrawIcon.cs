using System;
using System.IO;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;

// Run from assets with the .NET Framework C# compiler.
class DrawIcon
{
    static Color C(string hex)
    {
        return ColorTranslator.FromHtml("#" + hex);
    }

    static GraphicsPath Round(float x, float y, float w, float h, float r)
    {
        var p = new GraphicsPath();
        float d = r * 2;
        p.AddArc(x, y, d, d, 180, 90);
        p.AddArc(x + w - d, y, d, d, 270, 90);
        p.AddArc(x + w - d, y + h - d, d, d, 0, 90);
        p.AddArc(x, y + h - d, d, d, 90, 90);
        p.CloseFigure();
        return p;
    }

    static void Fill(Graphics g, Color c, float x, float y, float w, float h, float r)
    {
        using (var p = Round(x, y, w, h, r))
        using (var b = new SolidBrush(c))
            g.FillPath(b, p);
    }

    // Sampler-style preset pads: each pad is a saved display setup, the orange pad is the active one.
    static void Pad(Graphics g, float x, float y, float w, float r, float lip, string face, string edge)
    {
        Fill(g, C(edge), x, y + lip, w, w, r);
        Fill(g, C(face), x, y, w, w, r);
    }

    static Bitmap Render(int size)
    {
        bool tiny = size <= 24;
        using (var src = new Bitmap(1024, 1024))
        using (var g = Graphics.FromImage(src))
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.ScaleTransform(4, 4);
            using (var tile = Round(8, 8, 240, 240, 54))
            using (var bg = new LinearGradientBrush(new PointF(0, 8), new PointF(0, 248), C("202020"), C("0C0C0C")))
                g.FillPath(bg, tile);
            string[,] dark = { { "2E2E2E", "060606" } }, bone = { { "E9E9E4", "9E9E98" } }, orange = { { "FF5A1F", "A8360C" } };
            if (tiny)
            {
                // Four large pads stay legible at 16-24 pixels.
                var map = new[] { bone, orange, dark, bone };
                for (int i = 0; i < 4; i++)
                    Pad(g, 40 + (i % 2) * 96, 36 + (i / 2) * 96, 80, 16, 8, map[i][0, 0], map[i][0, 1]);
            }
            else
            {
                // The right column holds the bone function keys; one pad is lit.
                var map = new[] { dark, dark, bone, dark, dark, orange, dark, dark, bone };
                for (int i = 0; i < 9; i++)
                    Pad(g, 46 + (i % 3) * 58, 40 + (i / 3) * 58, 48, 10, 6, map[i][0, 0], map[i][0, 1]);
                using (var led = new SolidBrush(C("FF5A1F")))
                    g.FillEllipse(led, 205, 209, 10, 10);
                Fill(g, Color.FromArgb(89, C("E9E9E4")), 46, 211, 36, 6, 3);
            }

            var result = new Bitmap(size, size);
            using (var r = Graphics.FromImage(result))
            {
                r.InterpolationMode = InterpolationMode.HighQualityBicubic;
                r.PixelOffsetMode = PixelOffsetMode.HighQuality;
                r.DrawImage(src, new Rectangle(0, 0, size, size));
            }

            return result;
        }
    }

    static byte[] Encode(Bitmap b)
    {
        int n = b.Width;
        using (var mem = new MemoryStream())
        using (var w = new BinaryWriter(mem))
        {
            if (n >= 128)
                b.Save(mem, ImageFormat.Png);
            else
            {
                w.Write(40);
                w.Write(n);
                w.Write(n * 2);
                w.Write((short)1);
                w.Write((short)32);
                w.Write(0);
                w.Write(4 * n * n);
                w.Write(new byte[16]);
                for (int y = n - 1; y >= 0; y--)
                    for (int x = 0; x < n; x++)
                        w.Write(b.GetPixel(x, y).ToArgb());
                w.Write(new byte[((n + 31) / 32) * 4 * n]);
            }

            return mem.ToArray();
        }
    }

    static void Main()
    {
        int[] sizes =
        {
            16,
            20,
            24,
            28,
            32,
            40,
            48,
            64,
            96,
            128,
            256
        };
        var data = new List<byte[]>();
        using (var file = new BinaryWriter(File.Create("IconHarbor.ico")))
        {
            file.Write((short)0);
            file.Write((short)1);
            file.Write((short)sizes.Length);
            int offset = 6 + 16 * sizes.Length;
            foreach (int n in sizes)
                using (var image = Render(n))
                {
                    if (n == 256)
                        image.Save("IconHarbor.png", ImageFormat.Png);
                    var bytes = Encode(image);
                    data.Add(bytes);
                    file.Write((byte)n);
                    file.Write((byte)n);
                    file.Write((short)0);
                    file.Write((short)1);
                    file.Write((short)32);
                    file.Write(bytes.Length);
                    file.Write(offset);
                    offset += bytes.Length;
                }

            foreach (var bytes in data)
                file.Write(bytes);
        }
    }
}
