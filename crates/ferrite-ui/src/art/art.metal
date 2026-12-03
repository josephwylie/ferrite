// The glyph art on the GPU: one instance per cell of the grid. The vertex
// stage evaluates the prototype's field at the cell, picks its glyph and ink
// and places the glyph's atlas tile; cells too dim to paint collapse. Every
// hashed value comes from tables the CPU builds in double precision (see
// `field.rs`), so the picture matches the browser's.
#include <metal_stdlib>
using namespace metal;

struct ArtUniforms {
  uint cols, rows, stream_len, field;
  uint clear, reveal, texture_index, flicker_width;
  uint tiles_at, rows_at, cols_at, flicker_at;
  uint lattice_at, lattice_width, pad0, pad1;
  float scale, cell_w, cell_h, width;
  float height, t, cy, age;
  float opacity, baseline, pad2, pad3;
  float4 inks[3];
};

// Where the renderer placed the draw, in device pixels, and the opacity it
// is painted under (`Window::paint_shader`'s buffer 4).
struct ShaderArea {
  float4 bounds;
  float4 content_mask;
  float opacity;
};

struct ArtVertex {
  float4 position [[position]];
  float2 tile_position;
  float4 color [[flat]];
  float4 clip;
};

float smooth_step(float a, float b, float x) {
  float t = clamp((x - a) / (b - a), 0.0, 1.0);
  return t * t * (3.0 - 2.0 * t);
}

float clear_at(constant ArtUniforms *u, float dx, float dy) {
  if (u->clear == 0) {
    float2 outside = max(float2(fabs(dx) - 330.0, fabs(dy + 6.0) - 74.0), 0.0);
    return smooth_step(0.0, 1.0, (length(outside) - 6.0) / 26.0);
  }
  return smooth_step(0.0, 1.0, (length(float2(dx * 0.5, dy)) - 90.0) / 50.0);
}

float lattice(constant ArtUniforms *u, constant float *data, float ix, float iy) {
  return data[u->lattice_at + uint(iy) * u->lattice_width + uint(ix)];
}

float noise(constant ArtUniforms *u, constant float *data, float fx, float fy) {
  float ix = floor(fx), iy = floor(fy);
  float uu = fx - ix, vv = fy - iy;
  float a = uu * uu * (3.0 - 2.0 * uu), b = vv * vv * (3.0 - 2.0 * vv);
  return (lattice(u, data, ix, iy) * (1.0 - a) + lattice(u, data, ix + 1.0, iy) * a) * (1.0 - b) +
         (lattice(u, data, ix, iy + 1.0) * (1.0 - a) + lattice(u, data, ix + 1.0, iy + 1.0) * a) * b;
}

float brightness(constant ArtUniforms *u, constant float *data, uint col, uint row) {
  float x = float(col) * u->cell_w;
  float y = float(row) * u->cell_h;
  float t = u->t;
  if (u->field == 1) {
    float drift = noise(u, data, x / 90.0 + t * 0.02, y / 70.0) * 0.65 +
                  noise(u, data, x / 34.0 + 5.0, y / 26.0 + 2.0) * 0.35;
    float worn = noise(u, data, x / 22.0 + 9.0, y / 15.0 + 4.0) * 0.7 +
                 noise(u, data, x / 9.0 + 2.0, y / 7.0 + 6.0) * 0.3;
    return (0.18 + 0.82 * smooth_step(0.25, 0.8, drift)) * smooth_step(0.3, 0.48, worn);
  }
  float w = u->width;
  float dx = x - w * 0.5;
  float y0 = y - u->cy;
  float dy = y0 * 0.78;
  float r = length(float2(dx, dy)) + 1.0;
  float c = r * r * r / (dx * dx + 40.0);
  float g = w * 0.17;
  float dx2 = fabs(dx) + 7.0;
  float c2 = precise::pow(dx2 * dx2 + dy * dy, 1.5) / (dx2 * dx2 + 40.0);
  float line = precise::pow(0.5 + 0.5 * precise::cos(c / g * 6.283 - t * 0.35), 9.0) *
               smooth_step(0.42, 0.2, fabs(c2 - c) / g);
  uint flicker_i = uint(data[u->cols_at + col]);
  uint flicker_j = uint(data[u->rows_at + row * 4 + 2]);
  float flicker = 0.75 + 0.25 * data[u->flicker_at + flicker_j * u->flicker_width + flicker_i];
  float a = min(1.0, line * smooth_step(2.4, 0.1, c / w) * clear_at(u, dx, y0) * 1.15) * flicker;
  if (u->reveal != 0) {
    a *= smooth_step(0.0, 1.0, (u->age * w * 0.6 - c * 0.6) / 140.0);
  }
  return a;
}

uint tone_of(uint k) {
  if (k < 7) {
    return 1;
  }
  if (k >= 64 && k < 77) {
    return 2;
  }
  return 0;
}

vertex ArtVertex art_vertex(uint unit_vertex_id [[vertex_id]], uint cell [[instance_id]],
                            constant float2 *unit_vertices [[buffer(0)]],
                            constant ArtUniforms *u [[buffer(1)]],
                            constant float *data [[buffer(2)]],
                            constant uint2 *viewport [[buffer(3)]],
                            constant ShaderArea *area [[buffer(4)]],
                            texture2d<float> atlas [[texture(0)]]) {
  ArtVertex out;
  out.position = float4(-2.0, -2.0, 0.0, 1.0);
  out.tile_position = float2(0.0);
  out.color = float4(0.0);
  out.clip = float4(-1.0);

  uint col = cell % u->cols;
  uint row = cell / u->cols;
  float a = brightness(u, data, col, row);
  if (a < 0.05) {
    return out;
  }
  uint off = uint(data[u->rows_at + row * 4]);
  bool hot = data[u->rows_at + row * 4 + 1] > 0.5;
  uint k = (col + off) % u->stream_len;
  uint tone = (hot && a > 0.3) ? tone_of(k) : 0;
  float b = precise::pow(a, 0.75);
  float alpha = tone != 0 ? min(1.0, b * 1.2) : b;

  // Unscaled, where paint_glyph would put the glyph: x to a quarter device
  // pixel, the baseline to a whole one. Under a scale (the app arriving, the
  // launch art pulling away) the box is `grow` times the canvas, and the glyph
  // grows with it from its unsnapped place, as a scaled sprite does.
  float4 bounds = area->bounds;
  float grow = bounds.z / (u->width * u->scale);
  bool scaled = fabs(grow - 1.0) > 0.0001;
  float gx = bounds.x + float(col) * u->cell_w * u->scale * grow;
  float gy = bounds.y + (float(row) * u->cell_h + u->baseline) * u->scale * grow;
  float qx = scaled ? gx : floor(gx * 4.0 + 0.5) / 4.0;
  uint variant = scaled ? 0 : uint(fract(qx) * 4.0);
  float ix = scaled ? gx : trunc(qx);
  float iy = scaled ? gy : floor(gy + 0.5);

  uint tile_at = u->tiles_at + (k * 4 + variant) * 8;
  float4 tile = float4(data[tile_at], data[tile_at + 1], data[tile_at + 2], data[tile_at + 3]);
  float2 raster = float2(data[tile_at + 4], data[tile_at + 5]);
  if (data[tile_at + 7] < 0.5 || uint(data[tile_at + 6]) != u->texture_index) {
    return out;
  }

  float2 unit_vertex = unit_vertices[unit_vertex_id];
  float2 position = float2(ix, iy) + (raster + unit_vertex * tile.zw) * grow;
  float2 size = float2(viewport->x, viewport->y);
  out.position = float4(position / size * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
  out.tile_position = (tile.xy + unit_vertex * tile.zw) / float2(atlas.get_width(), atlas.get_height());
  float4 ink = u->inks[tone];
  out.color = float4(ink.rgb, alpha * u->opacity * area->opacity);

  float4 mask = area->content_mask;
  float2 lo = max(bounds.xy, mask.xy);
  float2 hi = min(bounds.xy + bounds.zw, mask.xy + mask.zw);
  out.clip = float4(position.x - lo.x, hi.x - position.x, position.y - lo.y, hi.y - position.y);
  return out;
}

fragment float4 art_fragment(ArtVertex in [[stage_in]], texture2d<float> atlas [[texture(0)]]) {
  if (any(in.clip < float4(0.0))) {
    return float4(0.0);
  }
  constexpr sampler atlas_sampler(mag_filter::linear, min_filter::linear);
  float4 color = in.color;
  color.a *= atlas.sample(atlas_sampler, in.tile_position).a;
  return color;
}
