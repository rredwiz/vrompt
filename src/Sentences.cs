using System.Text;
using System.Text.RegularExpressions;

namespace QuickRecord;

record struct Word(double At, double End, string Text);

/// <summary>From words with times to one tidy line per sentence.</summary>
static class Sentences
{
    static readonly HashSet<string> fillers = new() { "um", "uh", "uhm", "umm", "uhh", "er", "erm", "hmm", "mm", "mhm", "ah" };
    static string Bare(string w) => Regex.Replace(w.ToLowerInvariant(), @"[^\p{L}\p{N}']", "");
    static bool Ends(string w) => Regex.IsMatch(w, @"[.?!][""')\]]*$") && !Regex.IsMatch(w, @"^(e\.g|i\.e|etc|vs|mr|mrs|dr)\.$", RegexOptions.IgnoreCase);

    /// <summary>Takes out ums and words said twice by accident ("look at look at"). "Over here, over here" stays: that comma is meant.</summary>
    public static List<Word> Clean(IEnumerable<Word> words)
    {
        var w = new List<Word>();
        bool capital = false;
        foreach (var x in words)
        {
            if (x.Text.Length == 0) continue;
            if (fillers.Contains(Bare(x.Text)))
            {
                // Its full stop still ends the sentence before it; a capital at the start moves to the next word.
                if (char.IsUpper(x.Text[0])) capital = true;
                if (Ends(x.Text) && w.Count > 0 && !Ends(w[^1].Text)) w[^1] = w[^1] with { Text = w[^1].Text.TrimEnd(',') + x.Text[^1] };
                continue;
            }
            w.Add(capital ? x with { Text = char.ToUpperInvariant(x.Text[0]) + x.Text[1..] } : x);
            capital = false;
        }
        for (int n = 4; n >= 1; n--)
            for (int i = 0; i + 2 * n <= w.Count; i++)
            {
                bool twice = true;
                for (int k = 0; k < n && twice; k++) twice = Bare(w[i + k].Text) == Bare(w[i + n + k].Text) && Bare(w[i + k].Text) == w[i + k].Text.ToLowerInvariant();
                // "that that", "had had", "no no" and "very very" can be meant.
                if (!twice || (n == 1 && Bare(w[i].Text) is "that" or "had" or "no" or "very" or "really" or "so" or "bye" or "yeah")) continue;
                bool up = char.IsUpper(w[i].Text[0]);
                w.RemoveRange(i, n);
                if (up) w[i] = w[i] with { Text = char.ToUpperInvariant(w[i].Text[0]) + w[i].Text[1..] };
                i--;
            }
        return w;
    }

    public static List<(double at, string text)> Lines(IEnumerable<Word> words)
    {
        var lines = new List<(double, string)>();
        var sb = new StringBuilder();
        double start = 0, end = 0; int count = 0; bool closed = false;
        void Flush() { if (sb.Length > 0) lines.Add((start, sb.ToString())); sb.Clear(); count = 0; }
        foreach (var w in Clean(words))
        {
            // A new sentence, or such a long pause that its time would mislead. One or two words ("Yeah.") join what follows.
            if (sb.Length > 0 && ((closed && (count > 2 || w.At - end > 1.5)) || w.At - end > 4)) Flush();
            if (sb.Length == 0) start = w.At; else sb.Append(' ');
            sb.Append(w.Text); count++; end = w.End; closed = Ends(w.Text);
        }
        Flush();
        return lines;
    }

    /// <summary>Joins sentence pieces ("▁art", "ifact") to words.</summary>
    public static List<Word> FromTokens(double at, string[]? tokens, float[]? times)
    {
        var l = new List<Word>();
        if (tokens == null || times == null) return l;
        for (int i = 0; i < Math.Min(tokens.Length, times.Length); i++)
        {
            string t = tokens[i].Replace('▁', ' ');
            double a = at + times[i];
            if (l.Count == 0 || t.StartsWith(' ')) l.Add(new Word(a, a + 0.1, t.Trim()));
            else l[^1] = new Word(l[^1].At, a + 0.1, l[^1].Text + t);
        }
        return l.Where(x => x.Text.Length > 0).ToList();
    }
}
