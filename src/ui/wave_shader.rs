use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor};
use eframe::wgpu;
use egui::{Color32, Rect};

const UNIFORM_BYTES: usize = 160; // 10 x vec4<f32>, 16-byte std140 aligned

/// Uniform payload uploaded to the GPU every frame when `AppView::Wave` is visible.
#[derive(Debug, Clone, Copy)]
pub struct WaveUniforms {
    pub time: f32,
    pub energy: f32,
    pub bass: f32,
    pub play_amount: f32,
    pub rect_size: [f32; 2],
    pub corner_radius: f32,
    pub is_srgb_target: f32,
    pub accent_rgb: [f32; 3],
    pub mood_mix: f32,
    pub mood_rgb: [f32; 3],
    pub drift: f32,
    pub bg_rgb: [f32; 3],
    pub orb_y_norm: f32,
    pub spectrum: [f32; 16],
}

impl WaveUniforms {
    pub fn to_bytes(self) -> [u8; UNIFORM_BYTES] {
        let vals: [f32; 40] = [
            // vec4 0: u_time_state
            self.time,
            self.energy,
            self.bass,
            self.play_amount,
            // vec4 1: u_rect
            self.rect_size[0],
            self.rect_size[1],
            self.corner_radius,
            self.is_srgb_target,
            // vec4 2: u_accent
            self.accent_rgb[0],
            self.accent_rgb[1],
            self.accent_rgb[2],
            self.mood_mix,
            // vec4 3: u_mood
            self.mood_rgb[0],
            self.mood_rgb[1],
            self.mood_rgb[2],
            self.drift,
            // vec4 4: u_bg
            self.bg_rgb[0],
            self.bg_rgb[1],
            self.bg_rgb[2],
            self.orb_y_norm,
            // vec4 5..9: u_spec[0..4]
            self.spectrum[0],
            self.spectrum[1],
            self.spectrum[2],
            self.spectrum[3],
            self.spectrum[4],
            self.spectrum[5],
            self.spectrum[6],
            self.spectrum[7],
            self.spectrum[8],
            self.spectrum[9],
            self.spectrum[10],
            self.spectrum[11],
            self.spectrum[12],
            self.spectrum[13],
            self.spectrum[14],
            self.spectrum[15],
            // padding vec4 (reserved for future use, keeps clean 10-vec4 alignment)
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        let mut out = [0u8; UNIFORM_BYTES];
        for (i, v) in vals.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

struct WaveGpuResources {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform_buffer: wgpu::Buffer,
    is_srgb: bool,
}

struct WaveShaderCallback {
    uniforms: WaveUniforms,
}

impl CallbackTrait for WaveShaderCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = callback_resources.get::<WaveGpuResources>() {
            let mut u = self.uniforms;
            u.is_srgb_target = if res.is_srgb { 1.0 } else { 0.0 };
            queue.write_buffer(&res.uniform_buffer, 0, &u.to_bytes());
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        if let Some(res) = callback_resources.get::<WaveGpuResources>() {
            render_pass.set_pipeline(&res.pipeline);
            render_pass.set_bind_group(0, &res.bind_group, &[]);
            render_pass.draw(0..3, 0..1);
        }
    }
}

/// Initializes the WGSL render pipeline & uniform buffer inside `egui_wgpu`'s `callback_resources`.
/// Call once during `SpotikApp::new`. Returns `true` if GPU pipeline is ready.
pub fn init_wave_gpu(render_state: &RenderState) -> bool {
    let device = &render_state.device;
    let target_format = render_state.target_format;

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spotik_wave_shader"),
        source: wgpu::ShaderSource::Wgsl(WAVE_WGSL.into()),
    });

    let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spotik_wave_uniforms"),
        size: UNIFORM_BYTES as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("spotik_wave_bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(UNIFORM_BYTES as u64),
            },
            count: None,
        }],
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("spotik_wave_bg"),
        layout: &bind_group_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buffer.as_entire_binding(),
        }],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("spotik_wave_pipeline_layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spotik_wave_pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        multiview_mask: None,
        cache: None,
    });

    render_state
        .renderer
        .write()
        .callback_resources
        .insert(WaveGpuResources {
            pipeline,
            bind_group,
            uniform_buffer,
            is_srgb: target_format.is_srgb(),
        });
    true
}

/// Schedules the GPU audio-reactive Wave shader inside `rect`.
pub fn paint_wave_gpu(ui: &egui::Ui, rect: Rect, uniforms: WaveUniforms) {
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(
        rect,
        WaveShaderCallback { uniforms },
    ));
}

pub fn color32_to_rgb(c: Color32) -> [f32; 3] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
    ]
}

/// Synthesizes a smooth, musical 16-band procedural spectrum envelope when playing via
/// Spotify Soloist / Remote Connect (which do not expose raw PCM samples).
pub fn synthesize_musical_spectrum(
    position_ms: u64,
    track_seed: u64,
    is_playing: bool,
    volume: f32,
    bpm_hint: Option<f32>,
) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    if !is_playing {
        return out;
    }
    let vol = volume.clamp(0.15, 1.0);
    let bpm = bpm_hint.unwrap_or(98.0 + (track_seed % 38) as f32);
    let t = position_ms as f32 / 1000.0;
    let beat_hz = bpm / 60.0;
    let beat_phase = (t * beat_hz).fract();
    // Kick/bass envelope: sharp attack, smooth exponential decay per beat.
    let kick = (-beat_phase * 5.2).exp();
    let half_beat = ((t * beat_hz * 0.5).fract() * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let seed_f = (track_seed % 997) as f32 * 0.013;

    for (i, slot) in out.iter_mut().enumerate() {
        let fi = i as f32 / 15.0;
        let bass_weight = (1.0 - fi).powf(1.8);
        let mid_weight = (-(fi - 0.42).powi(2) * 9.0).exp();
        let high_weight = fi.powf(1.6);

        let wave_a = (t * (1.8 + fi * 4.2) + seed_f + i as f32 * 0.7).sin() * 0.5 + 0.5;
        let wave_b = (t * (3.1 + fi * 6.5) - seed_f * 1.7 + i as f32 * 1.3).cos() * 0.5 + 0.5;

        let val = bass_weight * (0.28 + 0.62 * kick)
            + mid_weight * (0.20 + 0.48 * wave_a * (0.5 + 0.5 * half_beat))
            + high_weight * (0.12 + 0.40 * wave_a * wave_b);
        *slot = (val * vol).clamp(0.04, 1.0);
    }
    out
}

const WAVE_WGSL: &str = r#"
struct Uniforms {
    u_time_state: vec4<f32>, // (time, energy, bass, play_amount)
    u_rect: vec4<f32>,       // (width, height, corner_radius, is_srgb)
    u_accent: vec4<f32>,     // (r, g, b, mood_mix)
    u_mood: vec4<f32>,       // (r, g, b, drift)
    u_bg: vec4<f32>,         // (r, g, b, orb_y_norm)
    u_spec: array<vec4<f32>, 4>,
    _pad: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    let p = positions[vid];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    // Map NDC [-1, 1] -> UV [0, 1] with y=0 at top
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn sample_spec(idx_f: f32) -> f32 {
    let clamped = clamp(idx_f, 0.0, 15.0);
    let i0 = u32(floor(clamped));
    let i1 = min(i0 + 1u, 15u);
    let f = fract(clamped);
    let v0 = u.u_spec[i0 / 4u][i0 % 4u];
    let v1 = u.u_spec[i1 / 4u][i1 % 4u];
    return mix(v0, v1, f);
}

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn noise2d(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u2 = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u2.x), mix(c, d, u2.x), u2.y);
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.5;
    let rot = mat2x2<f32>(0.80, -0.60, 0.60, 0.80);
    for (var i = 0; i < 4; i = i + 1) {
        acc += amp * noise2d(p);
        p = rot * p * 2.03 + vec2<f32>(1.7, 9.2);
        amp *= 0.5;
    }
    return acc;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p) - half_size + vec2<f32>(radius, radius);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - radius;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let size = max(u.u_rect.xy, vec2<f32>(1.0, 1.0));
    let px = in.uv * size;
    let half = size * 0.5;
    let box_d = sd_rounded_box(px - half, half, u.u_rect.z);

    // Smooth anti-aliased rounded card mask
    let card_alpha = 1.0 - smoothstep(-1.0, 0.75, box_d);
    if (card_alpha <= 0.001) {
        discard;
    }

    let t = u.u_time_state.x;
    let energy = u.u_time_state.y;
    let bass = u.u_time_state.z;
    let play = u.u_time_state.w;

    let accent = u.u_accent.rgb;
    let mood = u.u_mood.rgb;
    let mood_mix = u.u_accent.w;
    let primary_col = mix(accent, mood, mood_mix * 0.55);
    let secondary_col = mix(mood, accent * 0.7 + vec3<f32>(0.25, 0.15, 0.45), 0.45);
    let bg = u.u_bg.rgb;

    // Aspect-corrected coordinates centered on the Wave Orb
    let min_dim = min(size.x, size.y);
    let orb_center = vec2<f32>(size.x * 0.5, size.y * u.u_bg.w);
    let p = (px - orb_center) / (min_dim * 0.5);
    let dist = length(p);
    let angle = atan2(p.y, p.x);

    // Domain-warped fluid plasma nebula reacting to bass & play state
    let flow_speed = 0.18 + 0.35 * play + 0.30 * energy;
    let warp_q = vec2<f32>(
        fbm(p * 1.45 + vec2<f32>(t * flow_speed * 0.7, -t * flow_speed * 0.4)),
        fbm(p * 1.45 + vec2<f32>(-t * flow_speed * 0.5, t * flow_speed * 0.6) + vec2<f32>(5.2, 1.3))
    );
    let fluid = fbm(p * 1.85 + warp_q * (1.35 + 0.75 * bass) - vec2<f32>(0.0, t * flow_speed * 0.35));

    // Polar audio-reactive wave deformation using all 16 spectrum bands
    let sym_angle = abs(angle) / 3.14159265; // [0..1] symmetric left-right
    let spec_val = sample_spec(sym_angle * 15.0);
    let mid_spec = sample_spec(4.0 + sym_angle * 8.0);
    let high_spec = sample_spec(10.0 + sym_angle * 5.0);

    // Organic pulsing orb halo
    let orb_radius = 0.56 + 0.10 * bass + 0.14 * spec_val + 0.04 * sin(t * 2.2 + angle * 3.0);
    let radial_glow = exp(-max(dist - orb_radius * 0.55, 0.0) * (2.3 - 0.5 * energy));

    // 3 crisp harmonic wave rings modulated by frequency bands
    var rings = 0.0;
    for (var r_idx = 0; r_idx < 3; r_idx = r_idx + 1) {
        let rf = f32(r_idx);
        let target_r = 0.52 + rf * 0.24 + 0.08 * bass
            + 0.09 * sample_spec(sym_angle * 12.0 + rf * 1.5)
            + 0.03 * sin(angle * (3.0 + rf * 2.0) + t * (1.4 - rf * 0.35) * (0.4 + 0.8 * play));
        let ring_d = abs(dist - target_r);
        let thickness = 0.012 + 0.010 * energy;
        rings += smoothstep(thickness * 2.8, 0.0, ring_d) * (0.48 - rf * 0.11);
    }

    // Horizontal audio-reactive ribbon waves across the stage
    let ux = in.uv.x;
    let uy = in.uv.y - u.u_bg.w;
    let ribbon_spec = sample_spec(ux * 15.0);
    let wave1 = sin(ux * 8.5 + t * (1.1 + 1.5 * play) + warp_q.x * 2.2) * (0.045 + 0.10 * ribbon_spec);
    let wave2 = cos(ux * 13.0 - t * (0.9 + 1.2 * play) + warp_q.y * 2.0) * (0.03 + 0.07 * mid_spec);
    let ribbon1 = smoothstep(0.055, 0.0, abs(uy - wave1)) * (0.25 + 0.35 * play);
    let ribbon2 = smoothstep(0.040, 0.0, abs(uy - wave2)) * (0.18 + 0.28 * high_spec);

    // Combine colors smoothly over Obsidian dark surface
    let nebula_col = mix(primary_col, secondary_col, smoothstep(0.25, 0.82, fluid));
    var col = bg;
    col += nebula_col * (0.16 + 0.28 * fluid) * (0.55 + 0.65 * radial_glow);
    col += primary_col * radial_glow * (0.22 + 0.36 * bass + 0.22 * energy);
    col += mix(primary_col, vec3<f32>(1.0, 1.0, 1.0), 0.28) * rings * (0.55 + 0.65 * play);
    col += secondary_col * ribbon1 * 0.55;
    col += primary_col * ribbon2 * 0.45;

    // Subtle luminous card border
    let border_mask = smoothstep(-2.2, -0.4, box_d) * card_alpha;
    col = mix(col, primary_col * 0.85 + vec3<f32>(0.15), border_mask * (0.30 + 0.25 * energy));

    // Gentle vignette for text legibility
    let vig = 1.0 - smoothstep(0.75, 1.85, dist) * 0.28;
    col = clamp(col * vig, vec3<f32>(0.0), vec3<f32>(1.0));

    // Convert sRGB-authored color to linear if swapchain target is sRGB
    if (u.u_rect.w > 0.5) {
        col = pow(col, vec3<f32>(2.2));
    }

    return vec4<f32>(col, card_alpha);
}
"#;
