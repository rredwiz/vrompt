using Vortice.Direct3D11;

namespace QuickRecord;

/// <summary>Small stills for the picture that goes along with the text.</summary>
sealed class Shots
{
    public void Prepare(ID3D11Device d, ID3D11VideoDevice vd, ID3D11VideoContext1 vc, ID3D11VideoProcessorEnumerator en, uint w, uint h, uint tw, uint th, int cx, int cy, int cw, int ch) { }
    public void Take(ID3D11VideoProcessorInputView view, double at) { }
}
