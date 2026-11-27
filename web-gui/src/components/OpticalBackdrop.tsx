import React, { useEffect, useRef } from 'react';
import { useTheme } from './ThemeContext';

const VERT_SRC = `#version 300 es
in vec2 a_pos;
out vec2 v_uv;
void main() {
  v_uv = a_pos * 0.5 + 0.5;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}`;

const FRAG_SRC = `#version 300 es
precision highp float;
in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_time;
uniform vec2 u_mouse;
uniform float u_light;

// Sculpted multi-lobe liquid metal wave potential (smooth continuous studio ribbons)
float chromeSurface(vec2 p, float t) {
  float w1 = sin(p.x * 1.85 - p.y * 1.15 + t * 0.36);
  float w2 = cos(p.y * 2.15 + p.x * 0.95 - t * 0.29) * 0.72;
  float w3 = sin(length(p - vec2(0.42, -0.28)) * 3.4 - t * 0.38) * 0.52;
  float w4 = cos(length(p - vec2(-0.55, 0.38)) * 2.7 + t * 0.24) * 0.44;
  return (w1 + w2 + w3 + w4) * 0.5;
}

void main() {
  vec2 aspect = vec2(u_res.x / max(u_res.y, 1.0), 1.0);
  vec2 p = (v_uv - 0.5) * aspect;
  float t = u_time * 0.38;

  // High-precision normal for liquid mercury anisotropic reflections
  float eps = 0.008;
  float h0 = chromeSurface(p, t);
  float hx = chromeSurface(p + vec2(eps, 0.0), t);
  float hy = chromeSurface(p + vec2(0.0, eps), t);
  vec3 n = normalize(vec3((h0 - hx) * 2.1, (h0 - hy) * 2.1, 1.0));

  vec3 viewDir = normalize(vec3(0.0, 0.0, 1.0));
  vec2 mShift = (u_mouse - 0.5) * 0.55;
  vec3 keyLight = normalize(vec3(-0.62 + mShift.x, 0.74 - mShift.y, 0.78));
  vec3 rimLight = normalize(vec3(0.76 - mShift.x * 0.5, -0.58 + mShift.y * 0.5, 0.62));

  float ndotv = clamp(dot(n, viewDir), 0.0, 1.0);
  float fresnel = pow(1.0 - ndotv, 2.4);

  // Environment reflection curve (simulated chrome studio softbox reflection bands)
  vec3 refl = reflect(-viewDir, n);
  float envBand = smoothstep(-0.18, 0.45, sin(refl.x * 4.2 + refl.y * 2.8));
  float razorCrest = pow(max(dot(reflect(-keyLight, n), viewDir), 0.0), 34.0);
  float broadSheen = pow(max(dot(reflect(-keyLight, n), viewDir), 0.0), 6.0);
  float backSheen = pow(max(dot(reflect(-rimLight, n), viewDir), 0.0), 14.0);

  // Chromatic thin-film prism along specular chrome crests
  float cR = smoothstep(0.24, 0.96, razorCrest * 1.15 + fresnel * 0.48);
  float cG = smoothstep(0.28, 0.96, razorCrest * 1.02 + fresnel * 0.42);
  float cB = smoothstep(0.20, 0.94, razorCrest * 1.24 + fresnel * 0.56);
  vec3 prism = vec3(cR, cG, cB);

  // Architectural optical hairline studio grid (gives Snell bevels crisp lines to refract)
  vec2 gridPx = gl_FragCoord.xy;
  vec2 cell = abs(fract(gridPx / 56.0 - 0.5) - 0.5) * 56.0;
  float lineMask = 1.0 - smoothstep(0.0, 1.1, min(cell.x, cell.y));
  vec2 majorCell = abs(fract(gridPx / 224.0 - 0.5) - 0.5) * 224.0;
  float majorMask = 1.0 - smoothstep(0.0, 1.35, min(majorCell.x, majorCell.y));

  if (u_light < 0.5) {
    // DARK MODE: Deep Obsidian Studio + Sculpted Molten Liquid Chrome Waves + Subtle Thin-Film Crests
    vec3 abyss = mix(vec3(0.014, 0.018, 0.028), vec3(0.036, 0.048, 0.074), v_uv.y);
    // Flowing diagonal chrome studio ribbon (gives curved panel rims visible light to refract)
    float diagBand = smoothstep(0.0, 1.0, 0.5 + 0.5 * sin((p.x * 2.1 - p.y * 1.45) + h0 * 1.65));
    vec3 mercuryVal = mix(vec3(0.045, 0.058, 0.088), vec3(0.42, 0.49, 0.60), envBand * fresnel);
    vec3 col = mix(abyss, mercuryVal, 0.88);
    col += broadSheen * vec3(0.20, 0.25, 0.34) * 0.88;
    col += diagBand * fresnel * vec3(0.16, 0.21, 0.29) * 0.42;
    col += prism * vec3(0.76, 0.85, 0.98) * 0.72;
    // Delicate thin-film dispersion strictly along high specular ridges (Reference 2 liquid chrome)
    float crestEdge = smoothstep(0.26, 0.92, razorCrest);
    col += crestEdge * vec3(0.28, 0.42, 0.58) * 0.46;
    col += backSheen * vec3(0.32, 0.44, 0.60) * 0.58;
    // Whisper-subtle architectural hairline grid (refractable without reading as a cyber wireframe)
    col += vec3(0.56, 0.66, 0.82) * lineMask * 0.026;
    col += vec3(0.78, 0.86, 0.98) * majorMask * 0.052;
    fragColor = vec4(clamp(col, 0.0, 1.0), 1.0);
  } else {
    // LIGHT MODE: Luminous Pearl Studio + Sunlit Champagne Halo + Brushed Platinum Chrome
    vec3 botCool = vec3(0.840, 0.875, 0.926);
    vec3 topPearl = vec3(0.962, 0.974, 0.992);
    vec3 base = mix(botCool, topPearl, v_uv.y);

    float sunDist = length((v_uv - vec2(0.84, 0.82)) * aspect);
    float sunGlow = exp(-sunDist * sunDist * 1.7) * 0.76;
    base = mix(base, vec3(0.996, 0.962, 0.880), sunGlow);

    vec3 chromeRibbon = mix(vec3(0.74, 0.80, 0.88), vec3(1.0, 1.0, 1.0), envBand);
    vec3 col = mix(base, chromeRibbon, fresnel * 0.72);
    col += broadSheen * vec3(0.14, 0.16, 0.20) * 0.18;
    col += prism * vec3(0.97, 0.99, 1.0) * 0.36;
    col += backSheen * vec3(0.84, 0.90, 0.99) * 0.30;
    col -= vec3(0.18, 0.24, 0.33) * lineMask * 0.026;
    col -= vec3(0.22, 0.29, 0.40) * majorMask * 0.048;
    fragColor = vec4(clamp(col, 0.0, 1.0), 1.0);
  }
}`;

function compileShader(gl: WebGL2RenderingContext, type: number, source: string): WebGLShader | null {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    gl.deleteShader(shader);
    return null;
  }
  return shader;
}

export const OpticalBackdrop: React.FC = () => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const { theme } = useTheme();
  const themeRef = useRef(theme);
  themeRef.current = theme;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    if (theme === 'high-contrast') return;

    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const gl = canvas.getContext('webgl2', {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      powerPreference: 'low-power',
    });

    let rafId = 0;
    let pointerX = 0.5;
    let pointerY = 0.5;
    let smoothX = 0.5;
    let smoothY = 0.5;

    const onPointerMove = (e: PointerEvent) => {
      if (reducedMotion) return;
      pointerX = e.clientX / Math.max(window.innerWidth, 1);
      pointerY = e.clientY / Math.max(window.innerHeight, 1);
    };

    window.addEventListener('pointermove', onPointerMove, { passive: true });

    if (gl) {
      const vs = compileShader(gl, gl.VERTEX_SHADER, VERT_SRC);
      const fs = compileShader(gl, gl.FRAGMENT_SHADER, FRAG_SRC);
      if (vs && fs) {
        const prog = gl.createProgram();
        if (prog) {
          gl.attachShader(prog, vs);
          gl.attachShader(prog, fs);
          gl.linkProgram(prog);
          if (gl.getProgramParameter(prog, gl.LINK_STATUS)) {
            const buf = gl.createBuffer();
            gl.bindBuffer(gl.ARRAY_BUFFER, buf);
            gl.bufferData(
              gl.ARRAY_BUFFER,
              new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]),
              gl.STATIC_DRAW,
            );
            const locPos = gl.getAttribLocation(prog, 'a_pos');
            const locRes = gl.getUniformLocation(prog, 'u_res');
            const locTime = gl.getUniformLocation(prog, 'u_time');
            const locMouse = gl.getUniformLocation(prog, 'u_mouse');
            const locLight = gl.getUniformLocation(prog, 'u_light');

            const resize = () => {
              const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
              canvas.width = Math.max(1, Math.floor(window.innerWidth * dpr));
              canvas.height = Math.max(1, Math.floor(window.innerHeight * dpr));
              gl.viewport(0, 0, canvas.width, canvas.height);
            };
            resize();
            window.addEventListener('resize', resize);

            const start = performance.now();
            let lastFrame = 0;

            const renderFrame = (now: number) => {
              if (!document.hidden && (reducedMotion || now - lastFrame >= 32)) {
                lastFrame = now;
                smoothX += (pointerX - smoothX) * 0.08;
                smoothY += (pointerY - smoothY) * 0.08;
                gl.useProgram(prog);
                gl.bindBuffer(gl.ARRAY_BUFFER, buf);
                gl.enableVertexAttribArray(locPos);
                gl.vertexAttribPointer(locPos, 2, gl.FLOAT, false, 0, 0);
                gl.uniform2f(locRes, canvas.width, canvas.height);
                gl.uniform1f(locTime, reducedMotion ? 2.4 : (now - start) * 0.001);
                gl.uniform2f(locMouse, smoothX, smoothY);
                gl.uniform1f(locLight, themeRef.current === 'light' ? 1.0 : 0.0);
                gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
              }
              if (!reducedMotion) {
                rafId = requestAnimationFrame(renderFrame);
              }
            };

            rafId = requestAnimationFrame(renderFrame);

            return () => {
              cancelAnimationFrame(rafId);
              window.removeEventListener('resize', resize);
              window.removeEventListener('pointermove', onPointerMove);
              gl.deleteProgram(prog);
              gl.deleteShader(vs);
              gl.deleteShader(fs);
              gl.deleteBuffer(buf);
            };
          }
        }
      }
    }

    // Canvas2D graceful fallback when WebGL2 is unavailable
    const ctx = canvas.getContext('2d');
    const drawFallback = () => {
      if (!ctx) return;
      const w = (canvas.width = window.innerWidth);
      const h = (canvas.height = window.innerHeight);
      const isLight = themeRef.current === 'light';
      ctx.fillStyle = isLight ? '#eef2f8' : '#06080e';
      ctx.fillRect(0, 0, w, h);

      const grad = ctx.createRadialGradient(
        w * (isLight ? 0.84 : 0.25),
        h * (isLight ? 0.18 : 0.22),
        20,
        w * 0.5,
        h * 0.5,
        Math.max(w, h) * 0.75,
      );
      if (isLight) {
        grad.addColorStop(0, 'rgba(255, 241, 206, 0.72)');
        grad.addColorStop(0.5, 'rgba(222, 232, 246, 0.42)');
        grad.addColorStop(1, 'rgba(232, 238, 247, 0.0)');
      } else {
        grad.addColorStop(0, 'rgba(186, 208, 240, 0.22)');
        grad.addColorStop(0.55, 'rgba(65, 84, 114, 0.12)');
        grad.addColorStop(1, 'rgba(5, 7, 12, 0.0)');
      }
      ctx.fillStyle = grad;
      ctx.fillRect(0, 0, w, h);

      ctx.strokeStyle = isLight ? 'rgba(15, 23, 42, 0.028)' : 'rgba(220, 232, 250, 0.032)';
      ctx.lineWidth = 1;
      for (let gx = 0; gx < w; gx += 48) {
        ctx.beginPath();
        ctx.moveTo(gx + 0.5, 0);
        ctx.lineTo(gx + 0.5, h);
        ctx.stroke();
      }
      for (let gy = 0; gy < h; gy += 48) {
        ctx.beginPath();
        ctx.moveTo(0, gy + 0.5);
        ctx.lineTo(w, gy + 0.5);
        ctx.stroke();
      }
    };

    drawFallback();
    window.addEventListener('resize', drawFallback);
    return () => {
      cancelAnimationFrame(rafId);
      window.removeEventListener('resize', drawFallback);
      window.removeEventListener('pointermove', onPointerMove);
    };
  }, [theme]);

  if (theme === 'high-contrast') {
    return null;
  }

  return (
    <canvas
      ref={canvasRef}
      className="optical-backdrop-canvas"
      aria-hidden="true"
    />
  );
};
