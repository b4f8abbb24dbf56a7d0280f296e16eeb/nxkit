// Kernel-pass (kpass) compute helpers: 2x2 quad derivatives, exact 1-2 triangle rasterizer, and NVN blending.

struct dm_kp_vs_t {
    device float4* out;
    const device uchar* idx;
    uint count;
    uint first_or_base;
    uint base_instance;
    uint index_type; // 0=u8, 1=u16, 2=u32, 3=Arrays
    uint gl_depth;   // 1 = convert [-w,w] -> [0,w], 0 = keep [0,w]
    uint _pad;
};

struct dm_kp_fs_t {
    const device float4* verts; // 6 * 33 float4s: slot 0 = gl_Position, slot 1..32 = loc0..loc31
    float4 vp;                  // x, y, width, height (negative height = flipped Y)
    float4 depth_clear0;        // xy = [z_near, z_far], zw = unused
    uint4 sc;                   // scissor x, y, width, height (clipped to target)
    uint4 tri0;                 // i0, i1, i2, num_tris (1 or 2)
    uint4 tri1;                 // j0, j1, j2, flags (bits 0..1=cull, bit 2=front_cw, bits 4..7=load_clear_mask)
    uint4 meta;                 // x = vs_written_mask, y = color_count, z = unused, w = unused
    float4 clear_color[4];
    uint4 blend_cfg[4];         // x = enable|(wm<<1)|(op_rgb<<8)|(op_a<<12)|(fc<<16), y = src_rgb|(dst_rgb<<8)|(src_a<<16)|(dst_a<<24)
    float4 blend_const;
};

template<typename T>
static inline __attribute__((always_inline)) T dm_kp_dfdx(T v, uint lid) {
    T d = quad_shuffle_xor(v, 1u) - v;
    return (lid & 1u) ? -d : d;
}

template<typename T>
static inline __attribute__((always_inline)) T dm_kp_dfdy(T v, uint lid) {
    T d = quad_shuffle_xor(v, 2u) - v;
    return (lid & 2u) ? -d : d;
}

static inline __attribute__((always_inline)) bool dm_kp_top_left(float2 a, float2 b) {
    return (b.y < a.y) || (b.y == a.y && b.x > a.x);
}

struct dm_kp_hit_t {
    bool hit;
    bool front;
    uint i0, i1, i2;
    float3 b;       // perspective-correct barycentrics
    float4 frag;    // gl_FragCoord
};

static inline __attribute__((always_inline)) dm_kp_hit_t dm_kp_raster(
    constant dm_kp_fs_t& kp,
    float2 P
) {
    dm_kp_hit_t r;
    r.hit = false;
    r.front = true;
    r.i0 = kp.tri0.x;
    r.i1 = kp.tri0.y;
    r.i2 = kp.tri0.z;
    r.b = float3(1.0f, 0.0f, 0.0f);
    r.frag = float4(P.x, P.y, 0.0f, 1.0f);

    uint cull = kp.tri1.w & 3u;
    bool front_cw = (kp.tri1.w & 4u) != 0u;
    uint ntris = kp.tri0.w;

    for (uint t = 0u; t < ntris; t++) {
        uint3 idx = (t == 0u) ? kp.tri0.xyz : kp.tri1.xyz;
        float4 p0 = kp.verts[idx.x * 33u];
        float4 p1 = kp.verts[idx.y * 33u];
        float4 p2 = kp.verts[idx.z * 33u];
        if (p0.w <= 0.0f || p1.w <= 0.0f || p2.w <= 0.0f) continue;
        float iw0 = 1.0f / p0.w;
        float iw1 = 1.0f / p1.w;
        float iw2 = 1.0f / p2.w;
        float2 s0 = float2(kp.vp.x + (p0.x * iw0 * 0.5f + 0.5f) * kp.vp.z,
                           kp.vp.y + (0.5f - p0.y * iw0 * 0.5f) * kp.vp.w);
        float2 s1 = float2(kp.vp.x + (p1.x * iw1 * 0.5f + 0.5f) * kp.vp.z,
                           kp.vp.y + (0.5f - p1.y * iw1 * 0.5f) * kp.vp.w);
        float2 s2 = float2(kp.vp.x + (p2.x * iw2 * 0.5f + 0.5f) * kp.vp.z,
                           kp.vp.y + (0.5f - p2.y * iw2 * 0.5f) * kp.vp.w);
        float area = (s1.x - s0.x) * (s2.y - s0.y) - (s1.y - s0.y) * (s2.x - s0.x);
        if (area == 0.0f) continue;
        bool is_front = front_cw ? (area > 0.0f) : (area < 0.0f);
        if ((cull == 1u && is_front) || (cull == 2u && !is_front)) continue;
        if (area < 0.0f) {
            float2 ts = s1; s1 = s2; s2 = ts;
            float4 tp = p1; p1 = p2; p2 = tp;
            float tw = iw1; iw1 = iw2; iw2 = tw;
            uint ti = idx.y; idx.y = idx.z; idx.z = ti;
            area = -area;
        }
        float e0 = (s2.x - s1.x) * (P.y - s1.y) - (s2.y - s1.y) * (P.x - s1.x);
        float e1 = (s0.x - s2.x) * (P.y - s2.y) - (s0.y - s2.y) * (P.x - s2.x);
        float e2 = (s1.x - s0.x) * (P.y - s0.y) - (s1.y - s0.y) * (P.x - s0.x);
        bool in0 = (e0 > 0.0f) || (e0 == 0.0f && dm_kp_top_left(s1, s2));
        bool in1 = (e1 > 0.0f) || (e1 == 0.0f && dm_kp_top_left(s2, s0));
        bool in2 = (e2 > 0.0f) || (e2 == 0.0f && dm_kp_top_left(s0, s1));
        bool inside = in0 && in1 && in2;
        if (inside || (t == 0u && !r.hit)) {
            float inv_a = 1.0f / area;
            float3 l = float3(e0, e1, e2) * inv_a;
            float3 pw = l * float3(iw0, iw1, iw2);
            float wsum = pw.x + pw.y + pw.z;
            r.i0 = idx.x; r.i1 = idx.y; r.i2 = idx.z;
            r.front = is_front;
            r.b = (wsum != 0.0f) ? (pw / wsum) : l;
            float zndc = l.x * (p0.z * iw0) + l.y * (p1.z * iw1) + l.z * (p2.z * iw2);
            float sz = kp.depth_clear0.x + zndc * (kp.depth_clear0.y - kp.depth_clear0.x);
            r.frag = float4(P.x, P.y, sz, wsum);
            if (inside) {
                r.hit = true;
                return r;
            }
        }
    }
    return r;
}

static inline __attribute__((always_inline)) float3 dm_kp_bf_rgb(
    uint f, float4 src, float4 dst, float4 bc
) {
    switch (f) {
        case 1u: return float3(0.0f);
        case 3u: return src.rgb;
        case 4u: return 1.0f - src.rgb;
        case 5u: return float3(src.a);
        case 6u: return float3(1.0f - src.a);
        case 7u: return float3(dst.a);
        case 8u: return float3(1.0f - dst.a);
        case 9u: return dst.rgb;
        case 10u: return 1.0f - dst.rgb;
        case 11u: return float3(min(src.a, 1.0f - dst.a));
        case 0x61u: return bc.rgb;
        case 0x62u: return 1.0f - bc.rgb;
        case 0x63u: return float3(bc.a);
        case 0x64u: return float3(1.0f - bc.a);
        default: return float3(1.0f);
    }
}

static inline __attribute__((always_inline)) float dm_kp_bf_a(
    uint f, float4 src, float4 dst, float4 bc
) {
    switch (f) {
        case 1u: return 0.0f;
        case 3u:
        case 5u: return src.a;
        case 4u:
        case 6u: return 1.0f - src.a;
        case 7u:
        case 9u: return dst.a;
        case 8u:
        case 10u: return 1.0f - dst.a;
        case 11u: return 1.0f;
        case 0x61u:
        case 0x63u: return bc.a;
        case 0x62u:
        case 0x64u: return 1.0f - bc.a;
        default: return 1.0f;
    }
}

static inline __attribute__((always_inline)) float3 dm_kp_op3(uint op, float3 a, float3 b, float3 s, float3 d) {
    switch (op) {
        case 2u: return a - b;
        case 3u: return b - a;
        case 4u: return min(s, d);
        case 5u: return max(s, d);
        default: return a + b;
    }
}

static inline __attribute__((always_inline)) float dm_kp_op1(uint op, float a, float b, float s, float d) {
    switch (op) {
        case 2u: return a - b;
        case 3u: return b - a;
        case 4u: return min(s, d);
        case 5u: return max(s, d);
        default: return a + b;
    }
}

static inline __attribute__((always_inline)) float4 dm_kp_apply_blend(
    float4 src, float4 dst, float4 bc, uint4 cfg
) {
    uint fc = (cfg.x >> 16u) & 3u;
    if (fc == 1u) src = saturate(src);
    else if (fc == 2u) src = clamp(src, -1.0f, 1.0f);
    else if (fc == 3u) dst.a = 1.0f;

    float4 out = src;
    if ((cfg.x & 1u) != 0u) {
        uint sr = cfg.y & 0xffu;
        uint dr = (cfg.y >> 8u) & 0xffu;
        uint sa = (cfg.y >> 16u) & 0xffu;
        uint da = (cfg.y >> 24u) & 0xffu;
        uint op_r = (cfg.x >> 8u) & 0xfu;
        uint op_a = (cfg.x >> 12u) & 0xfu;
        float3 fr_s = dm_kp_bf_rgb(sr, src, dst, bc);
        float3 fr_d = dm_kp_bf_rgb(dr, src, dst, bc);
        float fa_s = dm_kp_bf_a(sa, src, dst, bc);
        float fa_d = dm_kp_bf_a(da, src, dst, bc);
        float3 s_term = select(src.rgb * fr_s, float3(0.0f), fr_s == 0.0f);
        float3 d_term = select(dst.rgb * fr_d, float3(0.0f), fr_d == 0.0f);
        float sa_term = (fa_s == 0.0f) ? 0.0f : (src.a * fa_s);
        float da_term = (fa_d == 0.0f) ? 0.0f : (dst.a * fa_d);
        out.rgb = dm_kp_op3(op_r, s_term, d_term, src.rgb, dst.rgb);
        out.a = dm_kp_op1(op_a, sa_term, da_term, src.a, dst.a);
    }
    if (fc == 1u) out = saturate(out);
    else if (fc == 2u) out = clamp(out, -1.0f, 1.0f);
    else if (fc == 3u) {
        out.rgb = select(min(max(out.rgb, float3(0.0f)), float3(65024.0f)), float3(0.0f), isnan(out.rgb));
        out.a = 1.0f;
    }

    uint wm = (cfg.x >> 1u) & 0xfu;
    if (wm != 0xfu) {
        out.x = (wm & 1u) ? out.x : dst.x;
        out.y = (wm & 2u) ? out.y : dst.y;
        out.z = (wm & 4u) ? out.z : dst.z;
        out.w = (wm & 8u) ? out.w : dst.w;
    }
    return out;
}
