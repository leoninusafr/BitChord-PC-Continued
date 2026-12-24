//! The background of a station's page: the cover's colours, mixing like paint in water. A
//! new song's spread out from the record as the last one's leave. Only soft shapes, so it's
//! painted at a third of the size, thirty times a second at most, and stretched. Written
//! twice like `crate::shader`: GLSL for OpenGL, WGSL for wgpu.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::glow::{self, HasContext};

use crate::art::{Art, SIZE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    /// Rings run out from the record on the kicks.
    #[default]
    Waves,
    Water,
    Ink,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Waves, Style::Water, Style::Ink];

    pub fn label(self) -> &'static str {
        match self {
            Style::Waves => "Ripples",
            Style::Water => "Water",
            Style::Ink => "Ink",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Style::Waves => "ripples",
            Style::Water => "water",
            Style::Ink => "ink",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|s| s.key() == key).unwrap_or_default()
    }

    /// How much of it moves, tuned by eye: any more and it's in the way.
    fn motion(self) -> f32 {
        match self {
            Style::Waves => 0.12,
            Style::Water => 0.5,
            Style::Ink => 0.2,
        }
    }
}

/// Rings under way at once; older ones have long faded.
const RINGS: usize = 4;

const FRAGMENT: &str = r#"
precision highp float;
uniform sampler2D u_a;
uniform sampler2D u_b;
uniform int u_style;
uniform float u_time;
uniform float u_k;
uniform float u_bass;
uniform vec3 u_place;
uniform vec2 u_rings[4];
IN vec2 v_uv;
#if NEW_SHADER_INTERFACE
out vec4 frag_color;
#define FRAG frag_color
#define TEX texture
#else
#define FRAG gl_FragColor
#define TEX texture2D
#endif

vec3 mod289(vec3 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
vec2 mod289(vec2 x) { return x - floor(x * (1.0 / 289.0)) * 289.0; }
vec3 permute(vec3 x) { return mod289(((x * 34.0) + 1.0) * x); }
float snoise(vec2 v) {
  const vec4 C = vec4(0.211324865405187, 0.366025403784439, -0.577350269189626, 0.024390243902439);
  vec2 i = floor(v + dot(v, C.yy));
  vec2 x0 = v - i + dot(i, C.xx);
  vec2 i1 = (x0.x > x0.y) ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
  vec4 x12 = x0.xyxy + C.xxzz;
  x12.xy -= i1;
  i = mod289(i);
  vec3 p = permute(permute(i.y + vec3(0.0, i1.y, 1.0)) + i.x + vec3(0.0, i1.x, 1.0));
  vec3 m = max(0.5 - vec3(dot(x0, x0), dot(x12.xy, x12.xy), dot(x12.zw, x12.zw)), 0.0);
  m = m * m; m = m * m;
  vec3 x = 2.0 * fract(p * C.www) - 1.0;
  vec3 h = abs(x) - 0.5;
  vec3 a0 = x - floor(x + 0.5);
  m *= 1.79284291400159 - 0.85373472095314 * (a0 * a0 + h * h);
  vec3 g;
  g.x = a0.x * x0.x + h.x * x0.y;
  g.yz = a0.yz * x12.xz + h.yz * x12.yw;
  return 130.0 * dot(m, g);
}

void main() {
  vec2 wide = vec2(u_place.z, 1.0);
  vec2 p = (v_uv - 0.5) * wide;
  vec2 from = (v_uv - u_place.xy) * wide;
  float d = length(from);
  float light = 1.0 + 0.07 * u_bass;
  vec2 w;
  p *= 1.0 - 0.02 * u_bass;
  if (u_style == 2) {
    float t = u_time * 0.07;
    vec2 a = vec2(snoise(p * 0.75 + vec2(t, -t * 0.6)), snoise(p * 0.75 + vec2(-t * 0.7, t) + 31.0));
    vec2 b = vec2(snoise(p * 1.1 + a * 0.75 + vec2(t * 0.9, t * 0.5) + 7.0), snoise(p * 1.1 + a * 0.75 + vec2(-t * 0.6, t * 0.8) + 63.0));
    vec2 c = vec2(snoise(p * 1.7 + b * 0.7 - t + 13.0), snoise(p * 1.7 + b * 0.7 + t + 87.0));
    w = 0.5 + 0.5 * sin((v_uv - 0.5) * 2.2 + a * 0.75 + b * 0.6 + c * 0.08);
  } else {
    vec2 q = p * 2.1;
    if (u_style == 0) {
      float push = 0.0;
      float glow = 0.0;
      for (int i = 0; i < 4; i++) {
        float x = d - 0.1 - u_rings[i].x * 0.3;
        float e = exp(-x * x * 70.0 - u_rings[i].x * 0.95) * u_rings[i].y;
        push += e * x * 9.0;
        glow += e;
      }
      q += from / max(d, 0.01) * push * 0.22;
      light = 1.0 + glow * 0.26;
    }
    float t = u_time * 0.32;
    for (int i = 1; i < 5; i++) {
      float f = float(i);
      q.x += 0.62 / f * sin(f * 1.3 * q.y + t + f * 1.7);
      q.y += 0.62 / f * cos(f * 1.2 * q.x + t * 0.8 + f * 2.3);
    }
    w = 0.5 + 0.47 * sin(q * 1.15);
    if (u_style == 0) {
      float s = 0.5 + 0.5 * sin(q.x * 1.9 + q.y * 1.3);
      light *= 0.82 + 0.5 * s * s * s;
    }
  }
  // The new song's colours come from the record, with a ragged edge.
  float k = 1.0;
  if (u_k < 1.0) {
    k = smoothstep(0.0, 0.55, u_k * 2.5 - d - 0.16 * sin(w.x * 6.0 + w.y * 5.0) * (1.0 - u_k));
  }
  vec3 color = mix(TEX(u_b, w).rgb, TEX(u_a, w).rgb, k);
  vec2 e = v_uv - 0.5;
  color *= 1.0 - dot(e, e) * 0.3;
  color = max(mix(vec3(dot(color, vec3(0.299, 0.587, 0.114))), color, 1.45), 0.0) * 0.82 * light;
  // Words stay readable over the brightest covers.
  float y = dot(color, vec3(0.299, 0.587, 0.114));
  FRAG = vec4(color / sqrt(1.0 + y * y * 5.0), 1.0);
}
"#;

/// Stretches the small picture over the page.
const STRETCH: &str = r#"
precision highp float;
uniform sampler2D u_a;
uniform float u_alpha;
IN vec2 v_uv;
#if NEW_SHADER_INTERFACE
out vec4 frag_color;
#define FRAG frag_color
#define TEX texture
#else
#define FRAG gl_FragColor
#define TEX texture2D
#endif
void main() {
  // Dithered, or the soft slopes would show steps.
  float grain = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))) - 0.5;
  FRAG = vec4(TEX(u_a, vec2(v_uv.x, 1.0 - v_uv.y)).rgb + grain * 1.5 / 255.0, 1.0) * u_alpha;
}
"#;

/// [`FRAGMENT`] and [`STRETCH`] in WGSL; keep them in step.
const WGSL: &str = r#"
struct U {
  time: f32,
  k: f32,
  bass: f32,
  style: f32,
  place: vec4<f32>,
  rings: array<vec4<f32>, 4>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex_a: texture_2d<f32>;
@group(0) @binding(2) var tex_b: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

struct VOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VOut {
  let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  var o: VOut;
  o.uv = vec2<f32>(p.x, 1.0 - p.y);
  o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
  return o;
}

fn mod289_3(x: vec3<f32>) -> vec3<f32> { return x - floor(x * (1.0 / 289.0)) * 289.0; }
fn mod289_2(x: vec2<f32>) -> vec2<f32> { return x - floor(x * (1.0 / 289.0)) * 289.0; }
fn permute(x: vec3<f32>) -> vec3<f32> { return mod289_3(((x * 34.0) + 1.0) * x); }
fn snoise(v: vec2<f32>) -> f32 {
  let C = vec4<f32>(0.211324865405187, 0.366025403784439, -0.577350269189626, 0.024390243902439);
  var i = floor(v + dot(v, C.yy));
  let x0 = v - i + dot(i, C.xx);
  var i1 = vec2<f32>(0.0, 1.0);
  if (x0.x > x0.y) { i1 = vec2<f32>(1.0, 0.0); }
  var x12 = x0.xyxy + C.xxzz;
  x12 = vec4<f32>(x12.xy - i1, x12.zw);
  i = mod289_2(i);
  let p = permute(permute(i.y + vec3<f32>(0.0, i1.y, 1.0)) + i.x + vec3<f32>(0.0, i1.x, 1.0));
  var m = max(0.5 - vec3<f32>(dot(x0, x0), dot(x12.xy, x12.xy), dot(x12.zw, x12.zw)), vec3<f32>(0.0));
  m = m * m;
  m = m * m;
  let x = 2.0 * fract(p * C.www) - 1.0;
  let h = abs(x) - 0.5;
  let a0 = x - floor(x + 0.5);
  m = m * (1.79284291400159 - 0.85373472095314 * (a0 * a0 + h * h));
  let g = vec3<f32>(a0.x * x0.x + h.x * x0.y, a0.yz * x12.xz + h.yz * x12.yw);
  return 130.0 * dot(m, g);
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
  let wide = vec2<f32>(u.place.z, 1.0);
  let p = (in.uv - 0.5) * wide * (1.0 - 0.02 * u.bass);
  let away = (in.uv - u.place.xy) * wide;
  let d = length(away);
  var light = 1.0 + 0.07 * u.bass;
  var w: vec2<f32>;
  if (u.style > 1.5) {
    let t = u.time * 0.07;
    let a = vec2<f32>(snoise(p * 0.75 + vec2<f32>(t, -t * 0.6)), snoise(p * 0.75 + vec2<f32>(-t * 0.7, t) + 31.0));
    let b = vec2<f32>(snoise(p * 1.1 + a * 0.75 + vec2<f32>(t * 0.9, t * 0.5) + 7.0), snoise(p * 1.1 + a * 0.75 + vec2<f32>(-t * 0.6, t * 0.8) + 63.0));
    let c = vec2<f32>(snoise(p * 1.7 + b * 0.7 - t + 13.0), snoise(p * 1.7 + b * 0.7 + t + 87.0));
    w = 0.5 + 0.5 * sin((in.uv - 0.5) * 2.2 + a * 0.75 + b * 0.6 + c * 0.08);
  } else {
    var q = p * 2.1;
    if (u.style < 0.5) {
      var push = 0.0;
      var glow = 0.0;
      for (var i = 0; i < 4; i++) {
        let ring = u.rings[i];
        let x = d - 0.1 - ring.x * 0.3;
        let e = exp(-x * x * 70.0 - ring.x * 0.95) * ring.y;
        push += e * x * 9.0;
        glow += e;
      }
      q += away / max(d, 0.01) * push * 0.22;
      light = 1.0 + glow * 0.26;
    }
    let t = u.time * 0.32;
    for (var i = 1; i < 5; i++) {
      let f = f32(i);
      q.x += 0.62 / f * sin(f * 1.3 * q.y + t + f * 1.7);
      q.y += 0.62 / f * cos(f * 1.2 * q.x + t * 0.8 + f * 2.3);
    }
    w = 0.5 + 0.47 * sin(q * 1.15);
    if (u.style < 0.5) {
      let s = 0.5 + 0.5 * sin(q.x * 1.9 + q.y * 1.3);
      light *= 0.82 + 0.5 * s * s * s;
    }
  }
  var k = 1.0;
  if (u.k < 1.0) {
    k = smoothstep(0.0, 0.55, u.k * 2.5 - d - 0.16 * sin(w.x * 6.0 + w.y * 5.0) * (1.0 - u.k));
  }
  var color = mix(textureSampleLevel(tex_b, samp, w, 0.0).rgb, textureSampleLevel(tex_a, samp, w, 0.0).rgb, k);
  let e = in.uv - 0.5;
  color = color * (1.0 - dot(e, e) * 0.3);
  let luma = vec3<f32>(0.299, 0.587, 0.114);
  color = max(mix(vec3<f32>(dot(color, luma)), color, 1.45), vec3<f32>(0.0)) * 0.82 * light;
  let y = dot(color, luma);
  return vec4<f32>(color / sqrt(1.0 + y * y * 5.0), 1.0);
}

@fragment
fn fs_stretch(in: VOut) -> @location(0) vec4<f32> {
  let grain = fract(52.9829189 * fract(dot(in.pos.xy, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
  return vec4<f32>(textureSampleLevel(tex_a, samp, in.uv, 0.0).rgb + grain * 1.5 / 255.0, 1.0) * u.k;
}
"#;

/// One look at it.
#[derive(Clone, Copy)]
struct Frame {
    style: Style,
    time: f32,
    k: f32,
    bass: f32,
    /// The record's middle as a share of the page, and the page's shape.
    place: [f32; 3],
    rings: [[f32; 2]; RINGS],
    alpha: f32,
}

struct Arts {
    now: Art,
    before: Art,
    /// Counts the changes, for whoever holds the textures.
    version: u64,
}

/// What the small picture shows: painted when, how big, of which art and style.
type Painted = (Instant, [u32; 2], u64, Style);

/// Whether the small picture is still good enough.
fn fresh(p: &Option<Painted>, size: [u32; 2], version: u64, style: Style) -> bool {
    p.is_some_and(|p| p.0.elapsed() < Duration::from_millis(30) && (p.1, p.2, p.3) == (size, version, style))
}

fn pixels(art: &Art, style: Style) -> &[u8] {
    if style == Style::Ink { &art.rgba } else { &art.fine }
}

/// Where the music has got to, for [`Water::stir`].
pub struct Music {
    pub playing: bool,
    /// 0 when unknown.
    pub bpm: f32,
    /// How many kicks there have been, and how hard the last one was.
    pub kick: (u32, f32),
    /// How far Automix is into the next song, whose art this has by then.
    pub mix: Option<f32>,
}

pub struct Water {
    gl: Arc<Mutex<Option<Gl>>>,
    wgpu: bool,
    arts: Arc<Mutex<Arts>>,
    /// The song whose colours come in, and how far they have.
    key: String,
    k: f32,
    run: f32,
    time: f32,
    bass: f32,
    rings: [[f32; 2]; RINGS],
    kicks: u32,
    since_ring: f32,
}

impl Water {
    pub fn new(gl: &glow::Context) -> anyhow::Result<Self> {
        Ok(Self::with(Arc::new(Mutex::new(Some(Gl::new(gl)?))), false))
    }

    pub fn new_wgpu(rs: &eframe::egui_wgpu::RenderState) -> Self {
        rs.renderer.write().callback_resources.insert(Wgpu::new(rs));
        Self::with(Default::default(), true)
    }

    fn with(gl: Arc<Mutex<Option<Gl>>>, wgpu: bool) -> Self {
        let idle = crate::art::idle();
        let arts = Arts { now: idle.clone(), before: idle, version: 1 };
        Self { gl, wgpu, arts: Arc::new(Mutex::new(arts)), key: String::new(), k: 1.0, run: 0.0, time: 20.0, bass: 0.0, rings: [[9.0, 0.0]; RINGS], kicks: 0, since_ring: 9.0 }
    }

    /// Whether that song's colours are here, or on their way in.
    pub fn has(&self, key: &str) -> bool {
        self.key == key
    }

    /// The colours of song `key` start to come in.
    pub fn pour(&mut self, key: &str, art: Art) {
        if self.key == key {
            return;
        }
        self.key = key.to_owned();
        let mut arts = self.arts.lock().unwrap();
        // Still on its way to the last ones: it goes on from about what there is of them.
        let k = self.k * self.k * (3.0 - 2.0 * self.k);
        let was = std::mem::replace(&mut arts.now, art);
        let part = |before: &[u8], now: &[u8]| before.iter().zip(now).map(|(b, n)| (*b as f32 + (*n as f32 - *b as f32) * k) as u8).collect();
        arts.before = Art { rgba: part(&arts.before.rgba, &was.rgba), fine: part(&arts.before.fine, &was.fine), accent: was.accent };
        arts.version += 1;
        self.k = 0.0;
    }

    /// Move on by `dt` seconds. `unseen`: it wasn't on screen until now. True while there's
    /// a change to finish even with the music paused.
    pub fn stir(&mut self, dt: f32, style: Style, music: &Music, unseen: bool) -> bool {
        self.run += (if music.playing { 1.0 } else { 0.0 } - self.run) * (1.0 - (-dt * 3.0).exp());
        // A mix spreads the colours just as far as the songs have got; else it's their own pace.
        let goal = music.mix.map_or(1.0, |x| x * (0.7 + 0.3 * x * x * x));
        self.k = if unseen { goal } else { self.k + (goal - self.k).clamp(0.0, dt / if music.mix.is_some() { 1.5 } else { 3.0 }) };

        let bpm = if music.bpm > 0.0 { music.bpm } else { 100.0 };
        let (count, hard) = music.kick;
        self.since_ring += dt;
        // Every other beat at most: one ring has room before the next.
        if count != self.kicks && music.playing && self.since_ring > 1.6 * 60.0 / bpm {
            self.rings.rotate_right(1);
            self.rings[0] = [0.0, hard];
            self.since_ring = 0.0;
        }
        self.kicks = count;
        for r in &mut self.rings {
            r[0] += dt;
        }
        let hit = self.rings[0][1] * (-4.5 * self.rings[0][0]).exp();
        self.bass += (hit - self.bass) * (1.0 - (-dt * if hit > self.bass { 16.0 } else { 6.0 }).exp());
        self.time = (self.time + dt * self.run * style.motion() * bpm / 100.0 * (0.1 + 0.1 * self.bass)) % 100_000.0;
        self.k < 1.0 && music.mix.is_none()
    }

    /// `record`: where the colours come from.
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect, record: egui::Pos2, style: Style, alpha: f32) {
        if rect.width() < 10.0 || rect.height() < 10.0 {
            return;
        }
        let at = (record - rect.min) / rect.size();
        let motion = style.motion();
        let k = self.k * self.k * (3.0 - 2.0 * self.k);
        let frame = Frame { style, time: self.time, k, bass: self.bass * motion, place: [at.x, at.y, rect.aspect_ratio()], rings: self.rings.map(|[age, hard]| [age, hard * motion]), alpha };
        let arts = self.arts.clone();
        if self.wgpu {
            painter.add(eframe::egui_wgpu::Callback::new_paint_callback(rect, WgpuPaint { arts, rect, frame }));
            return;
        }
        let state = self.gl.clone();
        let callback = eframe::egui_glow::CallbackFn::new(move |info, painter| {
            let vp = info.viewport_in_pixels();
            if let Some(gl) = state.lock().unwrap().as_mut()
                && vp.width_px >= 10
                && vp.height_px >= 10
            {
                // SAFETY: on the thread and context these were made with.
                unsafe { gl.paint(painter.gl(), &vp, &arts.lock().unwrap(), &frame) };
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(callback) });
    }

    pub fn destroy(&self, gl: &glow::Context) {
        if let Some(s) = self.gl.lock().unwrap().take() {
            unsafe {
                gl.delete_program(s.program);
                gl.delete_program(s.stretch);
                gl.delete_vertex_array(s.vao);
                gl.delete_framebuffer(s.small);
                for t in s.tex {
                    gl.delete_texture(t);
                }
            }
        }
    }
}

// -------------------------------------------------------------------- OpenGL

struct Gl {
    program: glow::Program,
    stretch: glow::Program,
    vao: glow::VertexArray,
    small: glow::Framebuffer,
    /// The art now and before, and the small picture.
    tex: [glow::Texture; 3],
    loc: [Option<glow::UniformLocation>; 8],
    stretch_loc: [Option<glow::UniformLocation>; 2],
    /// The art (and its blur) in the textures.
    holds: Option<(u64, bool)>,
    painted: Option<Painted>,
}

impl Gl {
    fn new(gl: &glow::Context) -> anyhow::Result<Self> {
        unsafe {
            let program = crate::shader::program(gl, FRAGMENT)?;
            let stretch = crate::shader::program(gl, STRETCH)?;
            let vao = gl.create_vertex_array().map_err(anyhow::Error::msg)?;
            let small = gl.create_framebuffer().map_err(anyhow::Error::msg)?;
            let tex = [crate::shader::texture(gl)?, crate::shader::texture(gl)?, crate::shader::texture(gl)?];
            let loc = ["u_a", "u_b", "u_style", "u_time", "u_k", "u_bass", "u_place", "u_rings"].map(|n| gl.get_uniform_location(program, n));
            let stretch_loc = ["u_a", "u_alpha"].map(|n| gl.get_uniform_location(stretch, n));
            Ok(Self { program, stretch, vao, small, tex, loc, stretch_loc, holds: None, painted: None })
        }
    }

    unsafe fn paint(&mut self, gl: &glow::Context, vp: &egui::epaint::ViewportInPixels, arts: &Arts, f: &Frame) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            let size = [(vp.width_px as u32).div_ceil(3), (vp.height_px as u32).div_ceil(3)];
            if !fresh(&self.painted, size, arts.version, f.style) {
                let holds = Some((arts.version, f.style == Style::Ink));
                if self.holds != holds {
                    fill(gl, self.tex[0], [SIZE; 2], Some(pixels(&arts.now, f.style)));
                    fill(gl, self.tex[1], [SIZE; 2], Some(pixels(&arts.before, f.style)));
                    self.holds = holds;
                }
                let onto = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.small));
                if self.painted.is_none_or(|p| p.1 != size) {
                    fill(gl, self.tex[2], size, None);
                    gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.tex[2]), 0);
                }
                gl.disable(glow::SCISSOR_TEST);
                gl.viewport(0, 0, size[0] as i32, size[1] as i32);
                gl.use_program(Some(self.program));
                let [a, b, style, time, k, bass, place, rings] = self.loc.each_ref();
                gl.bind_texture(glow::TEXTURE_2D, Some(self.tex[0]));
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.tex[1]));
                gl.uniform_1_i32(a.as_ref(), 0);
                gl.uniform_1_i32(b.as_ref(), 1);
                gl.uniform_1_i32(style.as_ref(), f.style as i32);
                gl.uniform_1_f32(time.as_ref(), f.time);
                gl.uniform_1_f32(k.as_ref(), f.k);
                gl.uniform_1_f32(bass.as_ref(), f.bass);
                gl.uniform_3_f32(place.as_ref(), f.place[0], f.place[1], f.place[2]);
                gl.uniform_2_f32_slice(rings.as_ref(), f.rings.as_flattened());
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_framebuffer(glow::FRAMEBUFFER, onto);
                gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                gl.enable(glow::SCISSOR_TEST);
                self.painted = Some((Instant::now(), size, arts.version, f.style));
            }
            gl.use_program(Some(self.stretch));
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex[2]));
            gl.uniform_1_i32(self.stretch_loc[0].as_ref(), 0);
            gl.uniform_1_f32(self.stretch_loc[1].as_ref(), f.alpha);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }
}

unsafe fn fill(gl: &glow::Context, tex: glow::Texture, size: [u32; 2], rgba: Option<&[u8]>) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, size[0] as i32, size[1] as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(rgba));
    }
}

// ---------------------------------------------------------------------- wgpu

/// Kept in egui-wgpu's callback resources.
struct Wgpu {
    paint: wgpu::RenderPipeline,
    stretch: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// For painting, and for stretching (which reads only the alpha, as `k`).
    uniforms: [wgpu::Buffer; 2],
    tex: [wgpu::Texture; 2],
    group: wgpu::BindGroup,
    /// The small picture, and what stretches it.
    small: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    holds: Option<(u64, bool)>,
    painted: Option<Painted>,
}

const UNIFORMS: usize = 4 + 4 + 4 * RINGS;

impl Wgpu {
    fn new(rs: &eframe::egui_wgpu::RenderState) -> Self {
        let device = &rs.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("water"), source: wgpu::ShaderSource::Wgsl(WGSL.into()) });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None };
        let texture = wgpu::BindingType::Texture { multisampled: false, sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2 };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water"),
            entries: &[
                entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, texture),
                entry(2, texture),
                entry(3, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("water"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipeline = |entry: &str, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("water"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), buffers: &[], compilation_options: Default::default() },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let uniforms = [0, 1].map(|_| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some("water uniforms"), size: UNIFORMS as u64 * 4, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        });
        let tex = [0, 1].map(|_| picture(device, [SIZE; 2], wgpu::TextureUsages::COPY_DST));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("water"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let views = tex.each_ref().map(|t| t.create_view(&Default::default()));
        let group = bind(device, &layout, &sampler, &uniforms[0], &views[0], &views[1]);
        Self {
            paint: pipeline("fs_main", wgpu::TextureFormat::Rgba8Unorm, wgpu::BlendState::REPLACE),
            stretch: pipeline("fs_stretch", rs.target_format, wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            layout,
            sampler,
            uniforms,
            tex,
            group,
            small: None,
            holds: None,
            painted: None,
        }
    }
}

fn picture(device: &wgpu::Device, size: [u32; 2], more: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("water"),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | more,
        view_formats: &[],
    })
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, uniforms: &wgpu::Buffer, a: &wgpu::TextureView, b: &wgpu::TextureView) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("water"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(a) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(b) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

struct WgpuPaint {
    arts: Arc<Mutex<Arts>>,
    rect: egui::Rect,
    frame: Frame,
}

impl eframe::egui_wgpu::CallbackTrait for WgpuPaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &eframe::egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut eframe::egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(s) = resources.get_mut::<Wgpu>() else { return Vec::new() };
        let f = &self.frame;
        let put = |to: &wgpu::Buffer, u: &[f32; UNIFORMS]| queue.write_buffer(to, 0, &u.iter().flat_map(|f| f.to_ne_bytes()).collect::<Vec<u8>>());
        let mut u = [0.0; UNIFORMS];
        u[1] = f.alpha;
        put(&s.uniforms[1], &u);
        let px = self.rect.size() * screen.pixels_per_point / 3.0;
        let size = [(px.x.ceil() as u32).max(1), (px.y.ceil() as u32).max(1)];
        let arts = self.arts.lock().unwrap();
        if fresh(&s.painted, size, arts.version, f.style) {
            return Vec::new();
        }
        let holds = Some((arts.version, f.style == Style::Ink));
        if s.holds != holds {
            crate::shader::write(queue, &s.tex[0], pixels(&arts.now, f.style));
            crate::shader::write(queue, &s.tex[1], pixels(&arts.before, f.style));
            s.holds = holds;
        }
        if s.small.is_none() || s.painted.is_none_or(|p| p.1 != size) {
            let view = picture(device, size, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
            let group = bind(device, &s.layout, &s.sampler, &s.uniforms[1], &view, &view);
            s.small = Some((view, group));
        }
        u[..8].copy_from_slice(&[f.time, f.k, f.bass, f.style as u32 as f32, f.place[0], f.place[1], f.place[2], 0.0]);
        for (to, ring) in u[8..].chunks_exact_mut(4).zip(f.rings) {
            to[..2].copy_from_slice(&ring);
        }
        put(&s.uniforms[0], &u);
        if let Some((view, _)) = &s.small {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                ..Default::default()
            });
            pass.set_pipeline(&s.paint);
            pass.set_bind_group(0, &s.group, &[]);
            pass.draw(0..3, 0..1);
        }
        s.painted = Some((Instant::now(), size, arts.version, f.style));
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &eframe::egui_wgpu::CallbackResources) {
        let Some(s) = resources.get::<Wgpu>() else { return };
        let Some((_, group)) = &s.small else { return };
        pass.set_pipeline(&s.stretch);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn music(kick: u32, mix: Option<f32>) -> Music {
        Music { playing: true, bpm: 120.0, kick: (kick, 1.0), mix }
    }

    #[test]
    fn colours_keep_pace_with_the_mix() {
        let mut w = Water::with(Default::default(), false);
        w.pour("a", crate::art::idle());
        assert!(w.stir(0.1, Style::Waves, &music(0, None), false) && w.k < 0.1);
        // Not on screen meanwhile: nothing to catch up on.
        assert!(!w.stir(0.1, Style::Waves, &music(0, None), true) && w.k == 1.0);
        w.pour("a", crate::art::idle());
        assert_eq!(w.k, 1.0);
        w.pour("b", crate::art::idle());
        for i in 0..=100 {
            w.stir(0.1, Style::Waves, &music(0, Some(i as f32 / 100.0)), false);
            assert!(w.k <= i as f32 / 100.0 + 1e-4);
        }
        assert!(w.k > 0.95);
        // Skipped just as the next one's colours start: the old ones stay behind them.
        let white = Art { rgba: vec![255; 16_384], fine: vec![255; 16_384], accent: egui::Color32::WHITE };
        w.k = 1.0;
        w.pour("c", white);
        let old = w.arts.lock().unwrap().before.fine.clone();
        w.pour("d", crate::art::idle());
        assert_eq!(w.arts.lock().unwrap().before.fine, old);
    }

    #[test]
    fn rings_leave_room_for_each_other() {
        let mut w = Water::with(Default::default(), false);
        let mut rings = 0;
        for i in 0..80 {
            // A kick on every beat: two a second for eight seconds.
            w.stir(0.1, Style::Waves, &music(1 + i / 5, None), false);
            rings += usize::from(w.rings[0][0] < 0.11 && w.rings[0][1] > 0.0);
        }
        assert!((7..=9).contains(&rings), "{rings}");
    }
}
