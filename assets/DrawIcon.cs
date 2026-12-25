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

    static LinearGradientBrush Gradient(string a, string b, int y, int end)
    {
        return new LinearGradientBrush(new Point(0, y), new Point(0, end), C(a), C(b))
        {
            WrapMode = WrapMode.TileFlipXY
        };
    }

    static void Poly(Graphics g, Brush fill, params int[] coords)
    {
        var points = new Point[coords.Length / 2];
        for (int i = 0; i < points.Length; i++)
            points[i] = new Point(coords[2 * i], coords[2 * i + 1]);
        g.FillPolygon(fill, points);
    }

    static Bitmap Render(int size)
    {
        bool tiny = size <= 24;
        using (var src = new Bitmap(1024, 1024))
        using (var g = Graphics.FromImage(src))
        {
            g.ScaleTransform(4, 4);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            var tile = new GraphicsPath();
            tile.AddArc(4, 4, 116, 116, 180, 90);
            tile.AddArc(136, 4, 116, 116, 270, 90);
            tile.AddArc(136, 136, 116, 116, 0, 90);
            tile.AddArc(4, 136, 116, 116, 90, 90);
            tile.CloseFigure();
            using (var sky = Gradient("174B86", "081437", 0, 230))
                g.FillPath(sky, tile);
            g.SetClip(tile);
            using (var light = new LinearGradientBrush(new Point(10, 0), new Point(110, 0), Color.FromArgb(45, 255, 205, 77), C("FFDF79")))
            {
                Poly(g, light, 16, 49, 96, 78, 96, 93, 16, 119);
                g.TranslateTransform(256, 0);
                g.ScaleTransform(-1, 1);
                Poly(g, light, 16, 49, 96, 78, 96, 93, 16, 119);
                g.ResetTransform();
                g.ScaleTransform(4, 4);
            }

            using (var gold = Gradient("FFF9BA", "FFAA23", 65, 103))
                g.FillRectangle(gold, tiny ? 107 : 111, 69, tiny ? 42 : 34, 32);
            Poly(g, Brushes.White, 85, 61, 128, 29, 171, 61);
            if (!tiny)
                g.FillEllipse(Brushes.White, 122, 25, 12, 12);
            Poly(g, Brushes.White, 104, 111, 152, 111, 172, 207, 84, 207);
            if (!tiny)
                using (var shade = new SolidBrush(C("B3DCFA")))
                    Poly(g, shade, 137, 112, 152, 112, 172, 207, 143, 207);
            Poly(g, Brushes.White, 82, 107, 174, 107, 166, 122, 90, 122);
            if (!tiny)
            {
                using (var navy = new SolidBrush(C("123561")))
                {
                    g.FillEllipse(navy, 120, 133, 16, 16);
                    g.FillRectangle(navy, 120, 141, 16, 13);
                }
            }

            var back = new GraphicsPath();
            back.AddBezier(-5, 188, 98, 241, 163, 130, 261, 168);
            back.AddLine(261, 168, 261, 260);
            back.AddLine(261, 260, -5, 260);
            back.CloseFigure();
            using (var sea = Gradient("54FAEC", "1080E7", 151, 236))
                g.FillPath(sea, back);
            var front = new GraphicsPath();
            front.AddBezier(-4, 174, 83, 132, 161, 252, 260, 182);
            front.AddLine(260, 182, 260, 260);
            front.AddLine(260, 260, -4, 260);
            front.CloseFigure();
            using (var sea = new LinearGradientBrush(new Point(-10, 155), new Point(268, 264), C("51FFDF"), C("0397D4")))
                g.FillPath(sea, front);
            var crest = new GraphicsPath();
            crest.AddBezier(15, 201, 99, 171, 146, 266, 252, 206);
            crest.AddLine(252, 206, 252, 260);
            crest.AddLine(252, 260, 15, 260);
            crest.CloseFigure();
            using (var deep = Gradient("0C8CE2", "1355BF", 190, 254))
                g.FillPath(deep, crest);
            g.ResetClip();
            using (var border = new Pen(Color.FromArgb(90, 149, 229, 255), tiny ? 6 : 2))
                g.DrawPath(border, tile);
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
