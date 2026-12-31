// 256 points as 16 times 16: sixteen threads, each with sixteen points in registers, one hand-over
// between the two rounds. A group is one hardware thread of the card. Positive exponent, no scaling.
groupshared float2 between[256];

float2 times(float2 a, float2 b) { return float2(mad(a.x, b.x, -a.y * b.y), mad(a.x, b.y, a.y * b.x)); }

void four(inout float2 a, inout float2 b, inout float2 c, inout float2 d)
{
    const float2 s = a + c, t = a - c, u = b + d, v = b - d;
    a = s + u;
    c = s - u;
    b = float2(t.x - v.y, t.y + v.x);
    d = float2(t.x + v.y, t.y - v.x);
}

// Sixteen points; point k + 4 m of the result lies in z[4 k + m].
void sixteen(inout float2 z[16])
{
    const float c = 0.92387953251f, s = 0.38268343236f, r = 0.70710678119f;
    [unroll] for (uint j = 0; j < 4; j++) four(z[j], z[j + 4], z[j + 8], z[j + 12]);
    z[5] = times(z[5], float2(c, s));
    z[9] = r * float2(z[9].x - z[9].y, z[9].x + z[9].y);
    z[13] = times(z[13], float2(s, c));
    z[6] = r * float2(z[6].x - z[6].y, z[6].x + z[6].y);
    z[10] = float2(-z[10].y, z[10].x);
    z[14] = r * float2(-z[14].x - z[14].y, z[14].x - z[14].y);
    z[7] = times(z[7], float2(s, c));
    z[11] = r * float2(-z[11].x - z[11].y, z[11].x - z[11].y);
    z[15] = times(z[15], float2(-c, -s));
    [unroll] for (uint k = 0; k < 4; k++) four(z[4 * k], z[4 * k + 1], z[4 * k + 2], z[4 * k + 3]);
}

uint order(uint at) { return (at >> 2) | ((at & 3) << 2); }

// In: thread n holds points n + 16 m in z[m]. Out: thread n holds results n + 16 order(m) in z[m].
void transform(inout float2 z[16], uint n)
{
    sixteen(z);
    const float a = 0.02454369260617026f * n, q = a * a;
    float2 w[16];
    w[0] = float2(1, 0);
    w[1] = float2(mad(q, mad(q, mad(q, mad(q, 1.0f / 40320, -1.0f / 720), 1.0f / 24), -0.5f), 1.0f),
        a * mad(q, mad(q, mad(q, -1.0f / 5040, 1.0f / 120), -1.0f / 6), 1.0f));
    [unroll] for (uint i = 2; i < 16; i++) w[i] = times(w[i >> 1], w[i - (i >> 1)]);
    [unroll] for (uint m = 0; m < 16; m++) between[16 * order(m) + n] = m == 0 ? z[0] : times(z[m], w[order(m)]);
    GroupMemoryBarrierWithGroupSync();
    [unroll] for (uint p = 0; p < 16; p++) z[p] = between[16 * n + p];
    GroupMemoryBarrierWithGroupSync();
    sixteen(z);
}
