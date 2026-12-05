use glimpse_plugin_sdk::Locale;

use crate::{tr, ui::html_escape};

/// Playback surface variant built by [`build_media_player_html`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPlayerKind {
    Audio,
    Video,
}

/// Display metadata passed into [`build_media_player_html`].
#[derive(Debug, Clone, Default)]
pub struct MediaPlayerMeta {
    pub title: String,
    pub subtitle: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub codec_badge: Option<String>,
    pub duration_secs: Option<f64>,
}

/// Unified Glimpse Islands Light/Dark WebView HTML shell with automatic `glimpse:ready` IPC
/// handshake after the first painted frame so the host reveals the surface with zero white flash.
pub fn build_html_shell(
    dark_mode: bool,
    title: &str,
    head_extra: &str,
    body_html: &str,
    script_js: &str,
) -> String {
    let (bg, surface, fg, muted, border, accent, accent_soft) = if dark_mode {
        (
            "#18181b",
            "#222328",
            "#eceef2",
            "#9da3ae",
            "rgba(255,255,255,0.10)",
            "#5a8dee",
            "rgba(90,141,238,0.18)",
        )
    } else {
        (
            "#ffffff",
            "#f5f6f8",
            "#1f2329",
            "#656d76",
            "rgba(15,23,42,0.10)",
            "#2563eb",
            "rgba(37,99,235,0.12)",
        )
    };
    let scheme = if dark_mode { "dark" } else { "light" };
    let safe_title = html_escape(title);
    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{scheme}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{safe_title}</title>
<style>
:root {{
  color-scheme: {scheme};
  --bg: {bg};
  --surface: {surface};
  --fg: {fg};
  --muted: {muted};
  --border: {border};
  --accent: {accent};
  --accent-soft: {accent_soft};
}}
* {{ box-sizing: border-box; }}
html, body {{
  margin: 0; padding: 0; width: 100%; height: 100%;
  background: var(--bg); color: var(--fg);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  -webkit-font-smoothing: antialiased;
  overflow: hidden;
}}
button {{
  font: inherit; color: inherit; cursor: pointer;
  border: 1px solid var(--border); background: var(--surface);
  border-radius: 8px; padding: 5px 10px;
  transition: background 120ms ease, border-color 120ms ease;
}}
button:hover {{ border-color: var(--accent); }}
button.active {{ background: var(--accent-soft); border-color: var(--accent); color: var(--accent); }}
</style>
{head_extra}
</head>
<body>
{body_html}
<script>
window.__glimpseSignalReady = function() {{
  if (window.__glimpseReadySent) return;
  window.__glimpseReadySent = true;
  requestAnimationFrame(function() {{
    requestAnimationFrame(function() {{
      try {{ window.ipc && window.ipc.postMessage('glimpse:ready'); }} catch (_) {{}}
    }});
  }});
}};
{script_js}
if (!window.__GLIMPSE_DEFER_READY__) {{
  window.__glimpseSignalReady();
}}
</script>
</body>
</html>"#
    )
}

/// Shared hardware-accelerated Audio / Video player shell streaming from
/// `window.__GLIMPSE_TARGET_URL__` (`glimpse-local://` HTTP `206 Partial Content`).
///
/// - **Audio mode**: Album artwork + live Web Audio API `AnalyserNode` Spectrum / Waveform canvas +
///   play/pause, seek bar, volume/mute, loop, playback rate (`0.75x..2x`), keyboard shortcuts.
/// - **Video mode**: Full-bleed hardware `<video>` + floating glass control bar + `window.__glimpsePlayer`
///   control bridge invoked by Glimpse Header actions via `HostEffect::WebEval`.
pub fn build_media_player_html(
    kind: MediaPlayerKind,
    dark_mode: bool,
    locale: Locale,
    meta: &MediaPlayerMeta,
    cover_data_uri: Option<&str>,
) -> String {
    let title = html_escape(&meta.title);
    let subtitle = html_escape(&meta.subtitle);
    let artist = meta.artist.as_deref().map(html_escape).unwrap_or_default();
    let album = meta.album.as_deref().map(html_escape).unwrap_or_default();
    let badge = meta
        .codec_badge
        .as_deref()
        .map(html_escape)
        .unwrap_or_default();

    let lbl_play = tr(locale, "播放", "播放", "再生", "Play");
    let lbl_pause = tr(locale, "暂停", "暫停", "一時停止", "Pause");
    let lbl_loop = tr(locale, "循环", "循環", "ループ", "Loop");
    let lbl_mute = tr(locale, "静音", "靜音", "ミュート", "Mute");
    let lbl_spectrum = tr(locale, "频谱", "頻譜", "スペクトラム", "Spectrum");
    let lbl_wave = tr(locale, "波形", "波形", "波形", "Waveform");
    let lbl_err = tr(
        locale,
        "当前系统 WebView 无法解码此媒体编码格式，可点击右上角「用默认应用打开」。",
        "目前系統 WebView 無法解碼此媒體編碼格式，可點擊右上角「以預設應用開啟」。",
        "システムの WebView でこのメディアコーデックを再生できません。既定のアプリで開いてください。",
        "This codec cannot be decoded by the system WebView. Click Open in Default App to play externally.",
    );

    match kind {
        MediaPlayerKind::Audio => {
            let cover_html = if let Some(uri) = cover_data_uri {
                format!(r#"<img class="cover" src="{uri}" alt="cover">"#)
            } else {
                r#"<div class="cover placeholder"><svg viewBox="0 0 24 24" width="44" height="44" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg></div>"#.to_string()
            };
            let artist_line = match (artist.is_empty(), album.is_empty()) {
                (false, false) => format!("{artist} · {album}"),
                (false, true) => artist,
                (true, false) => album,
                (true, true) => subtitle.clone(),
            };
            let badge_html = if badge.is_empty() {
                String::new()
            } else {
                format!(r#"<span class="pill">{badge}</span>"#)
            };
            let head_extra = r#"<style>
.wrap {
  height: 100%; display: flex; align-items: center; justify-content: center;
  padding: 20px;
}
.card {
  width: 100%; max-width: 640px;
  background: var(--surface); border: 1px solid var(--border); border-radius: 16px;
  padding: 20px; display: flex; flex-direction: column; gap: 16px;
}
.top { display: flex; gap: 16px; align-items: center; }
.cover {
  width: 96px; height: 96px; border-radius: 12px; object-fit: cover; flex-shrink: 0;
  border: 1px solid var(--border); background: var(--bg);
}
.cover.placeholder {
  display: flex; align-items: center; justify-content: center; color: var(--accent);
  background: var(--accent-soft);
}
.meta { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 4px; }
.title { font-size: 16px; font-weight: 650; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.sub { font-size: 12.5px; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.pill {
  display: inline-block; width: fit-content; margin-top: 4px;
  font-size: 11px; padding: 2px 8px; border-radius: 999px;
  background: var(--accent-soft); color: var(--accent); font-weight: 600;
}
.viz-box {
  position: relative; width: 100%; height: 116px; border-radius: 12px;
  background: var(--bg); border: 1px solid var(--border); overflow: hidden;
}
canvas#viz { width: 100%; height: 100%; display: block; }
.viz-mode {
  position: absolute; top: 8px; right: 8px; display: flex; gap: 4px;
}
.viz-mode button { font-size: 11px; padding: 2px 8px; border-radius: 6px; }
.seek-row { display: flex; align-items: center; gap: 10px; font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
input[type="range"] { flex: 1; accent-color: var(--accent); cursor: pointer; }
.controls { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.grp { display: flex; align-items: center; gap: 8px; }
.btn-play {
  background: var(--accent); color: #fff; border-color: var(--accent);
  padding: 6px 16px; font-weight: 600; min-width: 78px;
}
.btn-play:hover { opacity: 0.92; }
.vol { width: 82px; }
.err {
  display: none; font-size: 12px; padding: 10px 12px; border-radius: 10px;
  border: 1px solid rgba(239,68,68,0.35); background: rgba(239,68,68,0.10); color: var(--fg);
}
</style>"#;
            let body_html = format!(
                r#"<div class="wrap"><div class="card">
  <div class="top">
    {cover_html}
    <div class="meta">
      <div class="title">{title}</div>
      <div class="sub">{artist_line}</div>
      {badge_html}
    </div>
  </div>
  <div class="viz-box">
    <canvas id="viz"></canvas>
    <div class="viz-mode">
      <button id="m-spec" class="active" type="button">{lbl_spectrum}</button>
      <button id="m-wave" type="button">{lbl_wave}</button>
    </div>
  </div>
  <div class="seek-row">
    <span id="cur">0:00</span>
    <input id="seek" type="range" min="0" max="1000" value="0" step="1">
    <span id="dur">0:00</span>
  </div>
  <div class="controls">
    <div class="grp">
      <button id="play" class="btn-play" type="button">{lbl_play}</button>
      <button id="loop" type="button">{lbl_loop}</button>
      <button id="rate" type="button">1.0x</button>
    </div>
    <div class="grp">
      <button id="mute" type="button">{lbl_mute}</button>
      <input id="vol" class="vol" type="range" min="0" max="1" step="0.02" value="1">
    </div>
  </div>
  <div id="err" class="err">{lbl_err}</div>
  <audio id="media" preload="metadata"></audio>
</div></div>"#
            );
            let script_js = format!(
                r#"
(function() {{
  const media = document.getElementById('media');
  const playBtn = document.getElementById('play');
  const loopBtn = document.getElementById('loop');
  const rateBtn = document.getElementById('rate');
  const muteBtn = document.getElementById('mute');
  const seek = document.getElementById('seek');
  const vol = document.getElementById('vol');
  const curEl = document.getElementById('cur');
  const durEl = document.getElementById('dur');
  const errEl = document.getElementById('err');
  const canvas = document.getElementById('viz');
  const ctx2d = canvas.getContext('2d');
  const specBtn = document.getElementById('m-spec');
  const waveBtn = document.getElementById('m-wave');
  const PLAY_LBL = {play_lbl:?};
  const PAUSE_LBL = {pause_lbl:?};
  const RATES = [0.75, 1.0, 1.25, 1.5, 2.0];
  let rateIdx = 1;
  let vizMode = 'spectrum';
  let audioCtx = null, analyser = null, freqData = null, timeData = null;

  function fmt(sec) {{
    if (!isFinite(sec) || sec < 0) return '0:00';
    const s = Math.floor(sec);
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), r = s % 60;
    return h > 0 ? h + ':' + String(m).padStart(2, '0') + ':' + String(r).padStart(2, '0')
                 : m + ':' + String(r).padStart(2, '0');
  }}

  function ensureAudioGraph() {{
    if (audioCtx) {{
      if (audioCtx.state === 'suspended') audioCtx.resume().catch(function(){{}});
      return;
    }}
    try {{
      const AC = window.AudioContext || window.webkitAudioContext;
      if (!AC) return;
      audioCtx = new AC();
      const src = audioCtx.createMediaElementSource(media);
      analyser = audioCtx.createAnalyser();
      analyser.fftSize = 256;
      analyser.smoothingTimeConstant = 0.8;
      src.connect(analyser);
      analyser.connect(audioCtx.destination);
      freqData = new Uint8Array(analyser.frequencyBinCount);
      timeData = new Uint8Array(analyser.fftSize);
    }} catch (_) {{}}
  }}

  function resizeCanvas() {{
    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    canvas.width = Math.max(1, Math.floor(rect.width * dpr));
    canvas.height = Math.max(1, Math.floor(rect.height * dpr));
  }}
  resizeCanvas();
  window.addEventListener('resize', resizeCanvas);

  function drawViz() {{
    requestAnimationFrame(drawViz);
    const w = canvas.width, h = canvas.height;
    ctx2d.clearRect(0, 0, w, h);
    const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#3b82f6';
    const muted = getComputedStyle(document.documentElement).getPropertyValue('--border').trim() || 'rgba(128,128,128,0.25)';

    if (!analyser || media.paused) {{
      ctx2d.strokeStyle = muted;
      ctx2d.lineWidth = Math.max(1, window.devicePixelRatio || 1);
      ctx2d.beginPath();
      ctx2d.moveTo(0, h / 2);
      ctx2d.lineTo(w, h / 2);
      ctx2d.stroke();
      return;
    }}
    if (vizMode === 'spectrum') {{
      analyser.getByteFrequencyData(freqData);
      const bars = 48;
      const gap = Math.max(2, Math.floor(w * 0.004));
      const bw = Math.max(2, (w - gap * (bars + 1)) / bars);
      ctx2d.fillStyle = accent;
      for (let i = 0; i < bars; i++) {{
        const v = freqData[Math.floor(i * freqData.length / bars)] / 255;
        const bh = Math.max(3, v * (h - 14));
        const x = gap + i * (bw + gap);
        ctx2d.fillRect(x, h - bh - 4, bw, bh);
      }}
    }} else {{
      analyser.getByteTimeDomainData(timeData);
      ctx2d.strokeStyle = accent;
      ctx2d.lineWidth = Math.max(1.5, (window.devicePixelRatio || 1) * 1.4);
      ctx2d.beginPath();
      const slice = w / timeData.length;
      for (let i = 0; i < timeData.length; i++) {{
        const y = (timeData[i] / 128.0) * (h / 2);
        if (i === 0) ctx2d.moveTo(0, y);
        else ctx2d.lineTo(i * slice, y);
      }}
      ctx2d.stroke();
    }}
  }}
  drawViz();

  function syncPlayLabel() {{ playBtn.textContent = media.paused ? PLAY_LBL : PAUSE_LBL; }}
  function togglePlay() {{
    ensureAudioGraph();
    if (media.paused) media.play().catch(function(){{}});
    else media.pause();
  }}
  function toggleLoop() {{ media.loop = !media.loop; loopBtn.classList.toggle('active', media.loop); }}
  function toggleMute() {{ media.muted = !media.muted; muteBtn.classList.toggle('active', media.muted); }}
  function cycleRate() {{
    rateIdx = (rateIdx + 1) % RATES.length;
    media.playbackRate = RATES[rateIdx];
    rateBtn.textContent = RATES[rateIdx].toFixed(2).replace(/0$/, '') + 'x';
  }}

  playBtn.onclick = togglePlay;
  loopBtn.onclick = toggleLoop;
  muteBtn.onclick = toggleMute;
  rateBtn.onclick = cycleRate;
  specBtn.onclick = function() {{ vizMode = 'spectrum'; specBtn.classList.add('active'); waveBtn.classList.remove('active'); }};
  waveBtn.onclick = function() {{ vizMode = 'wave'; waveBtn.classList.add('active'); specBtn.classList.remove('active'); }};
  vol.oninput = function() {{ media.volume = parseFloat(vol.value); if (media.muted && media.volume > 0) toggleMute(); }};
  seek.oninput = function() {{
    if (isFinite(media.duration) && media.duration > 0) {{
      media.currentTime = (parseFloat(seek.value) / 1000) * media.duration;
    }}
  }};

  media.addEventListener('loadedmetadata', function() {{ durEl.textContent = fmt(media.duration); }});
  media.addEventListener('timeupdate', function() {{
    curEl.textContent = fmt(media.currentTime);
    if (isFinite(media.duration) && media.duration > 0) {{
      seek.value = String(Math.round((media.currentTime / media.duration) * 1000));
    }}
  }});
  media.addEventListener('play', syncPlayLabel);
  media.addEventListener('pause', syncPlayLabel);
  media.addEventListener('error', function() {{ errEl.style.display = 'block'; }});

  window.addEventListener('keydown', function(e) {{
    if (e.code === 'Space') {{ e.preventDefault(); togglePlay(); }}
    else if (e.code === 'ArrowLeft') {{ media.currentTime = Math.max(0, media.currentTime - 5); }}
    else if (e.code === 'ArrowRight') {{ media.currentTime = Math.min(media.duration || 0, media.currentTime + 5); }}
    else if (e.key === 'm' || e.key === 'M') {{ toggleMute(); }}
    else if (e.key === 'l' || e.key === 'L') {{ toggleLoop(); }}
  }});

  window.__glimpsePlayer = {{ togglePlay, toggleLoop, toggleMute, cycleRate }};
  if (window.__GLIMPSE_TARGET_URL__) {{
    media.src = window.__GLIMPSE_TARGET_URL__;
  }}
}})();"#,
                play_lbl = lbl_play,
                pause_lbl = lbl_pause,
            );
            build_html_shell(dark_mode, &meta.title, head_extra, &body_html, &script_js)
        }
        MediaPlayerKind::Video => {
            let head_extra = r#"<style>
.stage {
  position: relative; width: 100%; height: 100%;
  background: #0d0e11; display: flex; align-items: center; justify-content: center;
}
video {
  width: 100%; height: 100%; object-fit: contain; outline: none; background: #0d0e11;
}
.hud {
  position: absolute; top: 12px; left: 12px; display: flex; gap: 6px; pointer-events: none;
  opacity: 0; transition: opacity 180ms ease;
}
.stage:hover .hud { opacity: 1; }
.hud-pill {
  font-size: 11px; padding: 3px 9px; border-radius: 999px;
  background: rgba(15,17,21,0.72); color: #f3f4f6; border: 1px solid rgba(255,255,255,0.14);
  backdrop-filter: blur(8px);
}
.err {
  position: absolute; max-width: 460px; text-align: center; padding: 16px 20px;
  border-radius: 12px; background: rgba(24,24,27,0.92); color: #f4f4f5;
  border: 1px solid rgba(239,68,68,0.4); font-size: 13px; display: none;
}
</style>"#;
            let pill_html = if badge.is_empty() {
                format!(r#"<span class="hud-pill">{title}</span>"#)
            } else {
                format!(
                    r#"<span class="hud-pill">{title}</span><span class="hud-pill">{badge}</span>"#
                )
            };
            let body_html = format!(
                r#"<div class="stage">
  <video id="media" controls autoplay playsinline preload="metadata"></video>
  <div class="hud">{pill_html}<span id="rate-hud" class="hud-pill">1.0x</span></div>
  <div id="err" class="err">{lbl_err}</div>
</div>"#
            );
            let script_js = r#"
(function() {
  const media = document.getElementById('media');
  const errEl = document.getElementById('err');
  const rateHud = document.getElementById('rate-hud');
  const RATES = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
  let rateIdx = 2;
  let coverFit = false;

  function togglePlay() {
    if (media.paused) media.play().catch(function(){});
    else media.pause();
  }
  function toggleLoop() { media.loop = !media.loop; }
  function toggleMute() { media.muted = !media.muted; }
  function cycleRate() {
    rateIdx = (rateIdx + 1) % RATES.length;
    media.playbackRate = RATES[rateIdx];
    rateHud.textContent = RATES[rateIdx] + 'x';
  }
  function toggleFit() {
    coverFit = !coverFit;
    media.style.objectFit = coverFit ? 'cover' : 'contain';
  }

  media.addEventListener('error', function() { errEl.style.display = 'block'; });
  window.addEventListener('keydown', function(e) {
    if (e.code === 'Space') { e.preventDefault(); togglePlay(); }
    else if (e.code === 'ArrowLeft') { media.currentTime = Math.max(0, media.currentTime - 5); }
    else if (e.code === 'ArrowRight') { media.currentTime = Math.min(media.duration || 0, media.currentTime + 5); }
    else if (e.key === 'm' || e.key === 'M') { toggleMute(); }
    else if (e.key === 'l' || e.key === 'L') { toggleLoop(); }
  });

  window.__glimpsePlayer = { togglePlay, toggleLoop, toggleMute, cycleRate, toggleFit };
  if (window.__GLIMPSE_TARGET_URL__) {
    media.src = window.__GLIMPSE_TARGET_URL__;
  }
})();"#;
            build_html_shell(dark_mode, &meta.title, head_extra, &body_html, script_js)
        }
    }
}

/// Lightweight WebView image stage for multi-frame animated GIF/APNG/WebP and system-decoded
/// AVIF/HEIC images streaming directly from `window.__GLIMPSE_TARGET_URL__`.
pub fn build_web_image_html(
    dark_mode: bool,
    checkerboard: bool,
    title: &str,
    badge: Option<&str>,
) -> String {
    let checker_css = if checkerboard {
        if dark_mode {
            "background-image: linear-gradient(45deg, #252830 25%, transparent 25%), linear-gradient(-45deg, #252830 25%, transparent 25%), linear-gradient(45deg, transparent 75%, #252830 75%), linear-gradient(-45deg, transparent 75%, #252830 75%); background-size: 20px 20px; background-position: 0 0, 0 10px, 10px -10px, -10px 0px; background-color: #1e2025;"
        } else {
            "background-image: linear-gradient(45deg, #e7e9ee 25%, transparent 25%), linear-gradient(-45deg, #e7e9ee 25%, transparent 25%), linear-gradient(45deg, transparent 75%, #e7e9ee 75%), linear-gradient(-45deg, transparent 75%, #e7e9ee 75%); background-size: 20px 20px; background-position: 0 0, 0 10px, 10px -10px, -10px 0px; background-color: #f5f6f8;"
        }
    } else {
        "background: var(--bg);"
    };
    let head_extra = format!(
        r#"<style>
.stage {{
  position: relative; width: 100%; height: 100%; overflow: hidden;
  display: flex; align-items: center; justify-content: center; cursor: grab;
  {checker_css}
}}
.stage.dragging {{ cursor: grabbing; }}
img#pic {{
  max-width: 100%; max-height: 100%; object-fit: contain;
  transform-origin: center center; user-select: none; -webkit-user-drag: none;
}}
.badge {{
  position: absolute; bottom: 12px; right: 12px; font-size: 11px; padding: 3px 9px;
  border-radius: 999px; background: rgba(15,17,21,0.72); color: #f3f4f6;
  border: 1px solid rgba(255,255,255,0.14); pointer-events: none;
}}
</style>"#
    );
    let badge_html = badge
        .map(|b| format!(r#"<div class="badge">{}</div>"#, html_escape(b)))
        .unwrap_or_default();
    let body_html =
        format!(r#"<div id="stage" class="stage"><img id="pic" alt="">{badge_html}</div>"#);
    let script_js = r#"
(function() {
  const stage = document.getElementById('stage');
  const pic = document.getElementById('pic');
  let scale = 1, tx = 0, ty = 0, rot = 0, dragging = false, sx = 0, sy = 0;
  function apply() {
    pic.style.transform = 'translate(' + tx + 'px,' + ty + 'px) scale(' + scale + ') rotate(' + rot + 'deg)';
  }
  stage.addEventListener('wheel', function(e) {
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
    scale = Math.min(12, Math.max(0.2, scale * factor));
    apply();
  }, { passive: false });
  stage.addEventListener('mousedown', function(e) {
    dragging = true; sx = e.clientX - tx; sy = e.clientY - ty; stage.classList.add('dragging');
  });
  window.addEventListener('mousemove', function(e) {
    if (!dragging) return;
    tx = e.clientX - sx; ty = e.clientY - sy; apply();
  });
  window.addEventListener('mouseup', function() { dragging = false; stage.classList.remove('dragging'); });
  stage.addEventListener('dblclick', function() { scale = 1; tx = 0; ty = 0; rot = 0; apply(); });
  window.__glimpseImage = {
    zoom: function(d) { scale = d === 0 ? 1 : Math.min(12, Math.max(0.2, scale * (d > 0 ? 1.25 : 0.8))); if (d === 0) { tx = 0; ty = 0; } apply(); },
    rotateCw: function() { rot = (rot + 90) % 360; apply(); }
  };
  if (window.__GLIMPSE_TARGET_URL__) { pic.src = window.__GLIMPSE_TARGET_URL__; }
})();"#;
    build_html_shell(dark_mode, title, &head_extra, &body_html, script_js)
}
