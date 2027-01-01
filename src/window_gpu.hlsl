// GPU drawing of the page motion (window_gpu.rs). Each pixel shader writes one
// pixel of the overlay's picture, premultiplied by the overlay's opacity.
// ps_scene follows SceneRender::draw (window_motion.rs) step for step: the
// characters' displacement, the shafts that stay put, the edge easing of a
// pinned patch, the 8-bit fixed point bilinear lookup, then the lettering.

cbuffer Frame : register(b0) {
    int4 area;      // x, y, w, h in the picture: the source of ps_copy, the patch of ps_scene
    float4 misc;    // opacity, pinned, characters, shafts
    float4 misc2;   // lettering, fill color (r, g, b) of ps_fill
    int4 prect[8];  // character rect in the patch: x, y, w, h
    int4 pact[8];   // its moving part, in the rect: x, y, w, h
    float4 pa[8];   // sin, cos, mx, my
    float4 pb[8];   // chin drop, head x, head y, moving (1) or resting (0)
    float4 ppiv[8]; // pivot x, y in the rect
    float4 sma[4];  // shaft mouth x, y, axis x, y (patch pixels)
    float4 slr[4];  // shaft length, radius
    float4 sbd[4];  // shaft bounds left, top, right, bottom
    int4 drect[4];  // lettering rect in the patch: x, y, w, h
    float4 dm[4];   // lettering scale, dx, dy, moving (1) or resting (0)
    int4 airect;    // ps_ai: the AI part's rect in the picture: x, y, w, h
    float4 aim;     // ps_ai: way to the next frame, strength, feather, motion field (1) or none (0)
    float4 aif;     // ps_ai: the field's cell width, height, cells across, down
    float4 bma[8];  // held bar of a character: mouth x, y, axis x, y (patch pixels)
    float4 bgo[8];  // its length, radius, travel now, held (1), sliding whole (2) or none (0)
    float4 bsh[8];  // the travel in whole pixels x, y, feather
};

Texture2D<float4> Src : register(t0);
Texture2D<float2> W0 : register(t1);
Texture2D<float2> W1 : register(t2);
Texture2D<float2> W2 : register(t3);
Texture2D<float2> W3 : register(t4);
Texture2D<float2> W4 : register(t5);
Texture2D<float2> W5 : register(t6);
Texture2D<float2> W6 : register(t7);
Texture2D<float2> W7 : register(t8);
Texture2D<float> DA0 : register(t9);
Texture2D<float> DA1 : register(t10);
Texture2D<float> DA2 : register(t11);
Texture2D<float> DA3 : register(t12);
Texture2D<float4> DB0 : register(t13);
Texture2D<float4> DB1 : register(t14);
Texture2D<float4> DB2 : register(t15);
Texture2D<float4> DB3 : register(t16);
Texture2D<float> DF0 : register(t17);
Texture2D<float> DF1 : register(t18);
Texture2D<float> DF2 : register(t19);
Texture2D<float> DF3 : register(t20);
Texture2D<float4> A0 : register(t21);
Texture2D<float4> A1 : register(t22);
Texture2D<float2> AF : register(t23);

struct VSOut {
    float4 pos : SV_Position;
};

// One triangle over the whole target; the scissor rect picks the pixels.
VSOut vs_main(uint id : SV_VertexID) {
    float2 uv = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

uint3 bytes_at(int2 p) {
    return (uint3)floor(Src.Load(int3(p, 0)).rgb * 255.0 + 0.5);
}

float4 shown(float3 c) {
    float o = misc.x;
    return float4(c / 255.0 * o, o);
}

// A picture (the page, or a patch the CPU drew) copied as it is.
float4 ps_copy(VSOut i) : SV_Target {
    int2 p = int2(i.pos.xy) - area.xy;
    return shown((float3)bytes_at(p));
}

// The glisten of tears and sweat, as effects::overlay made it: laid by its blend
// state, out = picture * (what is there is drawn) + under * (1 - a).
float4 ps_fx(VSOut i) : SV_Target {
    return Src.Load(int3(int2(i.pos.xy) - area.xy, 0));
}

// The gauge along the edge.
float4 ps_fill(VSOut i) : SV_Target {
    return float4(misc2.yzw * misc.x, misc.x);
}

uint3 lerp8(uint3 a, uint3 b, uint f) {
    return (a * (256u - f) + b * f + 128u) >> 8;
}

float ease_inside(float d, float at, float mx) {
    float room = d < 0.0 ? mx - at : at;
    float need = 3.0 * abs(d);
    return room < need ? d * room / need : d;
}

void limit(int k, float x, float y, inout float dx, inout float dy) {
    float reach = 2.0 * (abs(dx) + abs(dy));
    float4 b = sbd[k];
    if (x + reach < b.x || x - reach > b.z || y + reach < b.y || y - reach > b.w) {
        return;
    }
    float ux = x - sma[k].x;
    float uy = y - sma[k].y;
    float along = clamp(ux * sma[k].z + uy * sma[k].w, 0.0, slr[k].x);
    float ex = ux - along * sma[k].z;
    float ey = uy - along * sma[k].w;
    float clearance = sqrt(ex * ex + ey * ey) - slr[k].y;
    float allowed = max(0.65 * clearance, 0.0);
    float travel = dx * dx + dy * dy;
    if (travel > allowed * allowed) {
        float s = allowed / sqrt(travel);
        dx *= s;
        dy *= s;
    }
}

float coverage(Texture2D<float> a, int x0, int y0, int x1, int y1, float fx, float fy) {
    float a00 = a.Load(int3(x0, y0, 0));
    float a10 = a.Load(int3(x1, y0, 0));
    float a01 = a.Load(int3(x0, y1, 0));
    float a11 = a.Load(int3(x1, y1, 0));
    float top = a00 + fx * (a10 - a00);
    float bottom = a01 + fx * (a11 - a01);
    return top + fy * (bottom - top);
}

// Sticker::draw_over for one pixel `l` of a lettering crop at `r`.
uint3 lettering(Texture2D<float> a, Texture2D<float4> base, int4 r, float4 m, int2 l, uint3 now) {
    float cx = (float)r.z / 2.0;
    float cy = (float)r.w / 2.0;
    float w = (float)(r.z - 1);
    float h = (float)(r.w - 1);
    float sx = ((float)l.x + 0.5 - cx - m.y) / m.x + cx - 0.5;
    float sy = ((float)l.y + 0.5 - cy - m.z) / m.x + cy - 0.5;
    bool inside = sx >= 0.0 && sx <= w && sy >= 0.0 && sy <= h;
    int x0 = 0, y0 = 0, x1 = 0, y1 = 0;
    float fx = 0.0, fy = 0.0, cover = 0.0;
    if (inside) {
        x0 = (int)sx;
        y0 = (int)sy;
        x1 = min(x0 + 1, r.z - 1);
        y1 = min(y0 + 1, r.w - 1);
        fx = sx - (float)x0;
        fy = sy - (float)y0;
        cover = coverage(a, x0, y0, x1, y1, fx, fy);
    }
    bool lift = a.Load(int3(l, 0)) >= 0.05;
    if (!lift && cover <= 0.001) {
        return now;
    }
    float3 under = lift ? floor(base.Load(int3(l, 0)).rgb * 255.0 + 0.5) : (float3)now;
    if (cover <= 0.001) {
        return (uint3)under;
    }
    int2 o = area.xy + r.xy;
    float3 c00 = (float3)bytes_at(o + int2(x0, y0));
    float3 c10 = (float3)bytes_at(o + int2(x1, y0));
    float3 c01 = (float3)bytes_at(o + int2(x0, y1));
    float3 c11 = (float3)bytes_at(o + int2(x1, y1));
    float3 top = c00 + fx * (c10 - c00);
    float3 bottom = c01 + fx * (c11 - c01);
    float3 s = top + fy * (bottom - top);
    return (uint3)floor(under + cover * (s - under) + 0.5);
}

float smooth01(float s) {
    s = saturate(s);
    return s * s * (3.0 - 2.0 * s);
}

#define PUPPET(I, TEX) \
    if (I < np && pb[I].w > 0.5) { \
        int2 r = g - prect[I].xy; \
        int4 act = pact[I]; \
        if (r.x >= act.x && r.x < act.x + act.z && r.y >= act.y && r.y < act.y + act.w) { \
            float2 hb = TEX.Load(int3(r, 0)); \
            if (hb.x + hb.y >= 0.002) { \
                float ox = (float)r.x - ppiv[I].x; \
                float oy = (float)r.y - ppiv[I].y; \
                dx += hb.x * ((pa[I].y - 1.0) * ox - pa[I].x * oy + pb[I].y) + hb.y * pa[I].z; \
                dy += hb.x * (pa[I].x * ox + (pa[I].y - 1.0) * oy + pb[I].x + pb[I].z) + hb.y * pa[I].w; \
            } \
        } \
    }

// PuppetRender::draw_ice_bar: the head (where it is and where it goes) travels
// along the bar; the bar is compressed toward its held end, or slides whole.
void held_bar(int k, Texture2D<float2> weights, int2 g, inout float dx, inout float dy) {
    int2 r = g - prect[k].xy;
    int4 act = pact[k];
    if (r.x < act.x || r.x >= act.x + act.z || r.y < act.y || r.y >= act.y + act.w) {
        return;
    }
    int w = prect[k].z, h = prect[k].w;
    float head = weights.Load(int3(r, 0)).x;
    int2 s = r - int2((int)bsh[k].x, (int)bsh[k].y);
    if (s.x >= 0 && s.x < w && s.y >= 0 && s.y < h) {
        head = max(head, weights.Load(int3(s, 0)).x);
    }
    float len = bgo[k].x, radius = bgo[k].y, advance = bgo[k].z, feather = bsh[k].z;
    float u = (float)g.x - bma[k].x, v = (float)g.y - bma[k].y;
    float along = u * bma[k].z + v * bma[k].w;
    float across = abs(u * bma[k].w - v * bma[k].z);
    float travel = advance * head;
    if (across < radius + feather && along > -radius && along < len + 2.0 * radius) {
        float cover = smooth01((radius + feather - across) / feather)
            * smooth01(1.0 + along / radius)
            * smooth01((len + 2.0 * radius - along) / radius);
        float to = bgo[k].w > 1.5 ? advance : advance * saturate((len - along) / (len - advance));
        travel += cover * (to - travel);
        dx *= 1.0 - cover;
        dy *= 1.0 - cover;
    }
    int edge = min(min(r.x, w - 1 - r.x), min(r.y, h - 1 - r.y));
    travel *= smooth01((float)edge / 8.0);
    dx += bma[k].z * travel;
    dy += bma[k].w * travel;
}

#define BAR(I, TEX) \
    if (I < np && bgo[I].w > 0.5) { \
        held_bar(I, TEX, g, dx, dy); \
    }

#define LETTERING(I, A, B, F) \
    if (I < nd && dm[I].w > 0.5) { \
        int2 l = g - drect[I].xy; \
        if (l.x >= 0 && l.y >= 0 && l.x < drect[I].z && l.y < drect[I].w) { \
            rgb = lettering(A, B, drect[I], dm[I], l, rgb); \
            if (F.Load(int3(l, 0)) > 0.5) { \
                rgb = bytes_at(area.xy + g); \
            } \
        } \
    }

float4 ps_scene(VSOut i) : SV_Target {
    int2 g = int2(i.pos.xy) - area.xy;
    int width = area.z;
    int height = area.w;
    int np = (int)misc.z;
    int ns = (int)misc.w;
    int nd = (int)misc2.x;
    float dx = 0.0;
    float dy = 0.0;
    PUPPET(0, W0)
    PUPPET(1, W1)
    PUPPET(2, W2)
    PUPPET(3, W3)
    PUPPET(4, W4)
    PUPPET(5, W5)
    PUPPET(6, W6)
    PUPPET(7, W7)
    BAR(0, W0)
    BAR(1, W1)
    BAR(2, W2)
    BAR(3, W3)
    BAR(4, W4)
    BAR(5, W5)
    BAR(6, W6)
    BAR(7, W7)
    uint3 rgb = bytes_at(area.xy + g);
    // A twentieth of a pixel does not show.
    if (!(abs(dx) < 0.05 && abs(dy) < 0.05)) {
        float x = (float)g.x;
        float y = (float)g.y;
        [unroll] for (int k = 0; k < 4; k++) {
            if (k < ns) {
                limit(k, x, y, dx, dy);
            }
        }
        if (!(abs(dx) < 0.05 && abs(dy) < 0.05)) {
            float wmax = (float)(width - 1);
            float hmax = (float)(height - 1);
            if (misc.y > 0.5) {
                dx = ease_inside(dx, x, wmax);
                dy = ease_inside(dy, y, hmax);
            }
            float sx = clamp(x - dx, 0.0, wmax);
            float sy = clamp(y - dy, 0.0, hmax);
            int x0 = (int)sx;
            int y0 = (int)sy;
            int x1 = min(x0 + 1, width - 1);
            int y1 = min(y0 + 1, height - 1);
            uint fx = (uint)((sx - (float)x0) * 256.0);
            uint fy = (uint)((sy - (float)y0) * 256.0);
            int2 o = area.xy;
            uint3 top = lerp8(bytes_at(o + int2(x0, y0)), bytes_at(o + int2(x1, y0)), fx);
            uint3 bottom = lerp8(bytes_at(o + int2(x0, y1)), bytes_at(o + int2(x1, y1)), fx);
            rgb = lerp8(top, bottom, fy);
        }
    }
    LETTERING(0, DA0, DB0, DF0)
    LETTERING(1, DA1, DB1, DF1)
    LETTERING(2, DA2, DB2, DF2)
    LETTERING(3, DA3, DB3, DF3)
    return shown((float3)rgb);
}

// ps_ai follows blend_ai and lay (window_motion.rs): one AI part's two frames,
// each moved along the motion between them (looked up every 4 pixels of a row),
// mixed by the way between them, laid over the scene at the strength of the
// fade-in and the feathered edge. The blend state lays it: out = ai * a + under * (1 - a).
float ai_edge(int i, int len) {
    return smooth01(((float)min(i, len - 1 - i) + 0.5) / aim.z);
}
int ai_nearest(float v) {
    int whole = (int)v;
    return max(0, whole + ((v - (float)whole) >= 0.5 ? 1 : 0));
}
float2 ai_field(float x, float y) {
    int gw = (int)aif.z, gh = (int)aif.w;
    float gx = clamp(x / aif.x - 0.5, 0.0, (float)(gw - 1));
    float gy = clamp(y / aif.y - 0.5, 0.0, (float)(gh - 1));
    int x0 = (int)gx, y0 = (int)gy;
    int x1 = min(x0 + 1, gw - 1), y1 = min(y0 + 1, gh - 1);
    float tx = gx - (float)x0, ty = gy - (float)y0;
    float2 a = AF.Load(int3(x0, y0, 0)), b = AF.Load(int3(x1, y0, 0));
    float2 c = AF.Load(int3(x0, y1, 0)), d = AF.Load(int3(x1, y1, 0));
    float2 top = a + (b - a) * tx, bottom = c + (d - c) * tx;
    return top + (bottom - top) * ty;
}
float4 ps_ai(VSOut i) : SV_Target {
    int2 p = int2(i.pos.xy) - airect.xy;
    int w = airect.z, h = airect.w;
    float t = aim.x;
    float a = aim.y * ai_edge(p.y, h) * ai_edge(p.x, w);
    int2 k0 = p, k1 = p;
    if (aim.w > 0.5) {
        float2 v = ai_field((float)((p.x / 4) * 4) + 2.0, (float)p.y + 0.5);
        k0 = int2(min(ai_nearest((float)p.x + -t * v.x), w - 1), min(ai_nearest((float)p.y + -t * v.y), h - 1));
        k1 = int2(min(ai_nearest((float)p.x + (1.0 - t) * v.x), w - 1), min(ai_nearest((float)p.y + (1.0 - t) * v.y), h - 1));
    }
    float3 c0 = floor(A0.Load(int3(k0, 0)).rgb * 255.0 + 0.5);
    float3 c1 = floor(A1.Load(int3(k1, 0)).rgb * 255.0 + 0.5);
    float3 ai = c0 * (1.0 - t) + c1 * t;
    return float4(ai / 255.0 * misc.x, a);
}
