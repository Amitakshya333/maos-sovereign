import React, { useEffect, useMemo, useState } from 'react';

/**
 * Generates optical Snell's Law superellipse bevel displacement maps strictly for
 * the side navigation Clear Liquid Glass rails (sidebar and compact side dock).
 *
 * Inside the center optical aperture, R=128 and G=128 (zero displacement so
 * navigation labels and telemetry stay 100% razor sharp). Along the outer
 * curved bezel, rays bend smoothly inward via a C2-continuous quintic bevel
 * profile and Snell-Descartes refraction (n1=1.0 -> n2=1.48) with zero
 * chromatic RGB splitting and zero outward corner sampling.
 */
function buildSnellDisplacementMap(
  width: number,
  height: number,
  radiusPx: number,
  bevelPx: number,
  strength: number,
): string {
  if (typeof document === 'undefined' || width < 4 || height < 4) return '';
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext('2d');
  if (!ctx) return '';

  const img = ctx.createImageData(width, height);
  const data = img.data;
  const halfW = width * 0.5;
  const halfH = height * 0.5;
  const r = Math.min(radiusPx, halfW - 1, halfH - 1);
  const innerLimitX = Math.max(0, halfW - Math.max(r, bevelPx) - 1);
  const innerLimitY = Math.max(0, halfH - Math.max(r, bevelPx) - 1);
  const ior = 1.48;
  const maxBend = Math.tan(0.85 - Math.asin(Math.min(0.99, Math.sin(0.85) / ior)));

  for (let y = 0; y < height; y++) {
    const py = y + 0.5 - halfH;
    const absPy = Math.abs(py);
    const ay = absPy - (halfH - r);
    const sy = py >= 0 ? 1 : -1;

    for (let x = 0; x < width; x++) {
      const idx = (y * width + x) * 4;
      const px = x + 0.5 - halfW;
      const absPx = Math.abs(px);

      if (absPx < innerLimitX && absPy < innerLimitY) {
        data[idx] = 128;
        data[idx + 1] = 128;
        data[idx + 2] = 128;
        data[idx + 3] = 255;
        continue;
      }

      const ax = absPx - (halfW - r);
      const sx = px >= 0 ? 1 : -1;

      const qx = Math.max(ax, 0);
      const qy = Math.max(ay, 0);
      const outLen = Math.hypot(qx, qy);
      const inDist = Math.min(Math.max(ax, ay), 0);
      const sdf = outLen + inDist - r;

      let dx = 0;
      let dy = 0;

      if (sdf <= 0 && sdf > -bevelPx) {
        const u = 1 + sdf / bevelPx;
        // C2-continuous quintic smoothstep so both bevel entry and rim exit stay crease-free
        const smooth = u * u * u * (u * (u * 6 - 15) + 10);
        const incidentAngle = smooth * 0.85;
        const refractedAngle = Math.asin(Math.min(0.99, Math.sin(incidentAngle) / ior));
        const normalizedBend = (Math.tan(incidentAngle - refractedAngle) / maxBend) * strength;

        let nx = 0;
        let ny = 0;
        if (outLen > 0.0001) {
          nx = (qx / outLen) * sx;
          ny = (qy / outLen) * sy;
        } else if (ax > ay) {
          nx = sx;
        } else {
          ny = sy;
        }

        // Positive outward normal in R/G channels makes Chromium feDisplacementMap
        // sample strictly inward inside the glass boundary, preventing corner star pinches.
        dx = nx * normalizedBend;
        dy = ny * normalizedBend;
      }

      data[idx] = Math.max(0, Math.min(255, Math.round(128 + dx * 127)));
      data[idx + 1] = Math.max(0, Math.min(255, Math.round(128 + dy * 127)));
      data[idx + 2] = 128;
      data[idx + 3] = 255;
    }
  }

  ctx.putImageData(img, 0, 0);
  return canvas.toDataURL('image/png');
}

function getInitialRailHeight(): number {
  if (typeof window === 'undefined') return 798;
  return Math.max(320, Math.round((window.innerHeight - 94) / 4) * 4);
}

export const LiquidGlassFilters: React.FC = () => {
  const [railHeight, setRailHeight] = useState<number>(getInitialRailHeight);

  useEffect(() => {
    const bodyEl = document.querySelector<HTMLElement>('.app-body');
    if (!bodyEl) return;

    const measure = () => {
      const rawH = bodyEl.clientHeight;
      if (rawH < 120) return;
      const quantized = Math.round(rawH / 4) * 4;
      setRailHeight((prev) => (Math.abs(prev - quantized) >= 4 ? quantized : prev));
    };

    measure();
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    ro?.observe(bodyEl);
    window.addEventListener('resize', measure);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, []);

  const { sidebarMap, railMap } = useMemo(() => {
    return {
      sidebarMap: buildSnellDisplacementMap(242, railHeight, 18, 13, 0.62),
      railMap: buildSnellDisplacementMap(58, railHeight, 18, 10, 0.56),
    };
  }, [railHeight]);

  if (!sidebarMap || !railMap) return null;

  return (
    <svg
      aria-hidden="true"
      width="0"
      height="0"
      style={{ position: 'absolute', width: 0, height: 0, pointerEvents: 'none' }}
    >
      <defs>
        <filter
          id="lg-refract-sidebar"
          x="0%"
          y="0%"
          width="100%"
          height="100%"
          colorInterpolationFilters="sRGB"
        >
          <feImage
            href={sidebarMap}
            x="0%"
            y="0%"
            width="100%"
            height="100%"
            preserveAspectRatio="none"
            result="snellSidebar"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellSidebar"
            scale="10"
            xChannelSelector="R"
            yChannelSelector="G"
          />
        </filter>

        <filter
          id="lg-refract-rail"
          x="0%"
          y="0%"
          width="100%"
          height="100%"
          colorInterpolationFilters="sRGB"
        >
          <feImage
            href={railMap}
            x="0%"
            y="0%"
            width="100%"
            height="100%"
            preserveAspectRatio="none"
            result="snellRail"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellRail"
            scale="8"
            xChannelSelector="R"
            yChannelSelector="G"
          />
        </filter>
      </defs>
    </svg>
  );
};
