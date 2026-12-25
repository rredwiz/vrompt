// How pieces of speech become one text, with a made-up model. dotnet run --project tests/text
using QuickRecord;

int bad = 0;
void Is(string what, object got, object want) { bool ok = Equals(got, want); if (!ok) bad++; Console.WriteLine($"{(ok ? "ok  " : "FAIL")} {what}{(ok ? "" : $"\n     got  {got}\n     want {want}")}"); }

// Three phrases with 5 s between them, so three pieces; each has a draft.
List<Phrase> Phrases() => Enumerable.Range(0, 3).Select(i => new Phrase { From = i * 112000, To = i * 112000 + 32000, Words = { new(i * 7, i * 7 + .2, "draft"), new(i * 7 + .3, i * 7 + .5, i.ToString()) } }).ToList();
List<Word> W(params string[] t) => t.Select((x, i) => new Word(0.4 + i * .3, 0.6 + i * .3, x)).ToList();
(string text, List<string> notes, int failed) Run(Func<int, List<Word>> model)
{
    var notes = new List<string>(); int n = 0;
    var r = Careful.Text(Phrases(), 400000, (_, _) => model(n++), () => { }, notes.Add);
    return (string.Join(" ", r.words.Select(x => x.Text)), notes, r.failed);
}

var good = new[] { W("Hello", "there"), W("Look", "here"), W("Bye") };
Is("three good pieces", Run(i => good[i]).text, "Hello there. Look here. Bye.");

// What Parakeet did in the long recordings: a word with no text, first, last, in the middle or alone.
Is("empty word first", Run(i => i == 1 ? W("", "Look", "here") : good[i]).text, "Hello there. Look here. Bye.");
Is("empty word last", Run(i => W(good[i].Select(x => x.Text).Append("").ToArray())).text, "Hello there. Look here. Bye.");
Is("empty word between", Run(i => i == 1 ? W("Look", "", "here") : good[i]).text, "Hello there. Look here. Bye.");
Is("nothing but an empty word", Run(i => i == 1 ? W("") : good[i]).text, "Hello there. Bye.");
Is("no words at all", Run(_ => new()).text, "");

// One bad piece costs one piece, and the log says which.
var r = Run(i => i == 1 ? throw new InvalidOperationException("boom") : good[i]);
Is("a piece that fails", r.text, "Hello there draft 1. Bye.");
Is("... is counted", r.failed, 1);
Is("... is named", r.notes.Count == 1 && r.notes[0].StartsWith("piece 2 of 3 at 7.0 s failed, draft used there: InvalidOperationException (boom) in "), true);
Is("... with its line", System.Text.RegularExpressions.Regex.IsMatch(r.notes[0], @"Program\.cs:\d+$"), true);
Is("every piece fails", Run(_ => throw new Exception("gone")).text, "draft 0 draft 1 draft 2.");

Console.WriteLine(bad == 0 ? "all good" : $"{bad} failed");
return bad == 0 ? 0 : 1;
