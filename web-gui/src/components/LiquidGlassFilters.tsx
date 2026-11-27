import React, { useMemo } from 'react';

/**
 * Generates an optical Snell's Law superellipse bevel displacement map as a Data URL.
 *
 * Inside the flat center lens, R=128 and G=128 (zero displacement so text/UI stays razor sharp).
 * Along the curved rim bevel, rays bend via Snell-Descartes refraction (n1=1.0 -> n2=1.48)
 * mapped across a smooth squircle signed distance field (SDF).
 */
function buildSnellDisplacementMap(
  width: number,
  height: number,
  radiusPx: number,
  bevelPx: number,
  strength: number,
): string {
  if (typeof document === 'undefined') return '';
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
  const ior = 1.48; // Optical crown glass index of refraction
  // Peak Snell deflection tan(0.92 - asin(sin(0.92)/1.48)) so outer bevel uses full 8-bit displacement range
  const maxBend = Math.tan(0.92 - Math.asin(Math.min(0.99, Math.sin(0.92) / ior)));

  for (let y = 0; y < height; y++) {
    const py = y + 0.5 - halfH;
    const ay = Math.abs(py) - (halfH - r);
    const sy = py >= 0 ? 1 : -1;

    for (let x = 0; x < width; x++) {
      const px = x + 0.5 - halfW;
      const ax = Math.abs(px) - (halfW - r);
      const sx = px >= 0 ? 1 : -1;

      const qx = Math.max(ax, 0);
      const qy = Math.max(ay, 0);
      const outLen = Math.hypot(qx, qy);
      const inDist = Math.min(Math.max(ax, ay), 0);
      const sdf = outLen + inDist - r; // <= 0 inside rounded rect

      let dx = 0;
      let dy = 0;

      if (sdf <= 0 && sdf > -bevelPx) {
        // Normalized rim coordinate u in [0, 1] from inner flat edge (0) to outer rim (1)
        const u = 1 + sdf / bevelPx;
        // Smooth Apple Liquid Glass meniscus curve (zero center warp, crisp convex perimeter lens)
        const slope = Math.pow(Math.sin(u * Math.PI * 0.5), 1.35);
        const incidentAngle = slope * 0.92;
        const refractedAngle = Math.asin(Math.min(0.99, Math.sin(incidentAngle) / ior));
        const normalizedBend = (Math.tan(incidentAngle - refractedAngle) / maxBend) * strength;

        // Compute outward unit normal of rounded-rect SDF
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

        dx = -nx * normalizedBend;
        dy = -ny * normalizedBend;
      }

      const idx = (y * width + x) * 4;
      data[idx] = Math.max(0, Math.min(255, Math.round(128 + dx * 127)));
      data[idx + 1] = Math.max(0, Math.min(255, Math.round(128 + dy * 127)));
      data[idx + 2] = 128;
      data[idx + 3] = 255;
    }
  }

  ctx.putImageData(img, 0, 0);
  return canvas.toDataURL('image/png');
}

export const LiquidGlassFilters: React.FC = () => {
  const { panelMap, capsuleMap } = useMemo(() => {
    return {
      panelMap: buildSnellDisplacementMap(256, 192, 22, 13, 0.96),
      capsuleMap: buildSnellDisplacementMap(224, 72, 34, 12, 1.0),
    };
  }, []);

  if (!panelMap || !capsuleMap) return null;

  return (
    <svg
      aria-hidden="true"
      width="0"
      height="0"
      style={{ position: 'absolute', width: 0, height: 0, pointerEvents: 'none' }}
    >
      <defs>
        {/* Crisp Snell's Law Clear Liquid Glass rim refraction for workspace panels */}
        <filter
          id="lg-refract-panel"
          x="0%"
          y="0%"
          width="100%"
          height="100%"
          colorInterpolationFilters="sRGB"
        >
          <feImage
            href={panelMap}
            x="0%"
            y="0%"
            width="100%"
            height="100%"
            preserveAspectRatio="none"
            result="snellMap"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellMap"
            scale="36"
            xChannelSelector="R"
            yChannelSelector="G"
          />
        </filter>

        {/* Prismatic RGB Dispersion + Snell refraction for Liquid Chrome capsules & dock */}
        <filter
          id="lg-refract-chrome"
          x="0%"
          y="0%"
          width="100%"
          height="100%"
          colorInterpolationFilters="sRGB"
        >
          <feImage
            href={capsuleMap}
            x="0%"
            y="0%"
            width="100%"
            height="100%"
            preserveAspectRatio="none"
            result="snellCapsule"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellCapsule"
            scale="40"
            xChannelSelector="R"
            yChannelSelector="G"
            result="dispR"
          />
          <feColorMatrix
            in="dispR"
            type="matrix"
            values="1 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 1 0"
            result="chanR"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellCapsule"
            scale="29"
            xChannelSelector="R"
            yChannelSelector="G"
            result="dispG"
          />
          <feColorMatrix
            in="dispG"
            type="matrix"
            values="0 0 0 0 0  0 1 0 0 0  0 0 0 0 0  0 0 0 1 0"
            result="chanG"
          />
          <feDisplacementMap
            in="SourceGraphic"
            in2="snellCapsule"
            scale="18"
            xChannelSelector="R"
            yChannelSelector="G"
            result="dispB"
          />
          <feColorMatrix
            in="dispB"
            type="matrix"
            values="0 0 0 0 0  0 0 0 0 0  0 0 1 0 0  0 0 0 1 0"
            result="chanB"
          />
          <feBlend mode="screen" in="chanR" in2="chanG" result="rg" />
          <feBlend mode="screen" in="rg" in2="chanB" />
        </filter>
      </defs>
    </svg>
  );
};
