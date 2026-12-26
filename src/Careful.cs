using System.Diagnostics;

namespace QuickRecord;

/// <summary>A stretch of voice between two pauses, and what the draft model heard in it.</summary>
class Phrase { public int From, To; public float[] Sound = Array.Empty<float>(); public List<Word> Words = new(); }

/// <summary>
/// The whole recording again with the good model. Phrases are put together to pieces of up to 15 s: enough around a word to
/// understand it, and not so much that the model starts to skip. A piece that goes wrong costs only itself: the draft stands in.
/// </summary>
static class Careful
{
    const double Rate = 16000;

    /// <param name="run">The model: from sample, to sample, to words with times from the start of that stretch.</param>
    /// <param name="drafted">Waits until every phrase has its draft.</param>
    /// <param name="note">For the log: what went wrong and where, never what was said.</param>
    public static (List<Word> words, int pieces, int filled, int failed) Text(List<Phrase> phrases, int length, Func<int, int, List<Word>> run, Action drafted, Action<string> note)
    {
        var pieces = new List<List<Phrase>>();
        foreach (var p in phrases)
        {
            if (pieces.Count > 0 && p.To - pieces[^1][0].From <= 15 * Rate && p.From - pieces[^1][^1].To <= Rate) pieces[^1].Add(p);
            else pieces.Add(new() { p });
        }
        var said = new List<List<Word>?>();
        int before = 0;
        foreach (var piece in pieces)
        {
            try
            {
                // A little room around it, but never into the neighbour's words.
                int from = Math.Max(before, piece[0].From - 6400), to = Math.Min(length, piece[^1].To + 4800);
                var words = run(from, to).Where(x => x.Text.Length > 0).Select(x => x with { At = from / Rate + x.At, End = from / Rate + x.End }).ToList();
                said.Add(OnTime(words, piece, 0.3));
            }
            catch (Exception e) { said.Add(null); note($"{Name(said.Count - 1)} failed, draft used there: {Where(e)}"); }
            before = piece[^1].To;
        }
        drafted();
        var all = new List<Word>(); int filled = 0;
        for (int i = 0; i < pieces.Count; i++)
        {
            try
            {
                // Now and then it leaves a whole phrase out. The draft heard it, so take the draft there.
                var draft = pieces[i].SelectMany(p => p.Words).Where(x => x.Text.Length > 0).ToList();
                bool skipped = said[i] == null || (draft.Count >= 4 && said[i]!.Count * 2 < draft.Count);
                if (skipped) filled++;
                var part = skipped ? draft : said[i]!;
                if (part.Count == 0) continue;
                // A piece often comes without its last full stop. A capital after the pause says that there was one.
                if (all.Count > 0 && char.IsUpper(part[0].Text[0]) && !part[0].Text.StartsWith("I'") && part[0].Text != "I") Close(all);
                all.AddRange(part);
            }
            catch (Exception e) { said[i] = null; note($"{Name(i)} could not be joined: {Where(e)}"); }
        }
        if (all.Count > 0) Close(all);
        return (all, pieces.Count, filled, said.Count(x => x == null));

        string Name(int i) => $"piece {i + 1} of {pieces.Count} at {pieces[i][0].From / Rate:0.0} s";
    }

    /// <summary>
    /// The models name a word a little late. Where a phrase begins is known much better, from the voice itself, and that is the
    /// time a line gets; so the text and the clock in the video agree.
    /// </summary>
    public static List<Word> OnTime(List<Word> words, List<Phrase> phrases, double late)
    {
        var l = words.Select(x => x with { At = Math.Max(0, x.At - late), End = Math.Max(0, x.End - late) }).ToList();
        foreach (var p in phrases)
        {
            double begin = p.From / Rate;
            int i = words.FindIndex(x => x.At >= begin);
            if (i >= 0 && words[i].At < begin + 1.2) l[i] = l[i] with { At = begin, End = Math.Max(begin, l[i].End) };
        }
        return l;
    }

    static void Close(List<Word> w)
    {
        if (char.IsLetterOrDigit(w[^1].Text[^1])) w[^1] = w[^1] with { Text = w[^1].Text + "." };
    }

    /// <summary>"IndexOutOfRangeException in Close, Careful.cs:78": enough to find it, on one line.</summary>
    public static string Where(Exception e)
    {
        var frames = new StackTrace(e, true).GetFrames();
        var f = frames.FirstOrDefault(x => x.GetMethod()?.DeclaringType?.Assembly == typeof(Careful).Assembly) ?? frames.FirstOrDefault();
        string line = f?.GetFileName() is { } file ? $", {Path.GetFileName(file)}:{f.GetFileLineNumber()}" : "";
        return $"{e.GetType().Name} ({e.Message.ReplaceLineEndings(" ")}) in {f?.GetMethod()?.Name ?? "?"}{line}";
    }
}
