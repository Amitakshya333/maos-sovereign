import React from 'react';

export const LiquidChromeMark: React.FC<{ size?: number }> = ({ size = 28 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 36 36"
    fill="none"
    aria-label="MAOS Sovereign emblem"
    className="liquid-chrome-mark"
  >
    <defs>
      <linearGradient id="maos-chrome-bezel" x1="4" y1="3" x2="32" y2="33" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stopColor="#ffffff" />
        <stop offset="28%" stopColor="#cbd5e1" />
        <stop offset="52%" stopColor="#334155" />
        <stop offset="76%" stopColor="#e2e8f0" />
        <stop offset="100%" stopColor="#ffffff" />
      </linearGradient>
      <linearGradient id="maos-chrome-core" x1="8" y1="7" x2="28" y2="29" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stopColor="#ffffff" stopOpacity="0.96" />
        <stop offset="35%" stopColor="#94a3b8" stopOpacity="0.72" />
        <stop offset="65%" stopColor="#1e293b" stopOpacity="0.92" />
        <stop offset="100%" stopColor="#f8fafc" stopOpacity="0.95" />
      </linearGradient>
      <linearGradient id="maos-chrome-inner" x1="18" y1="9" x2="18" y2="27" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stopColor="#ffffff" stopOpacity="0.85" />
        <stop offset="100%" stopColor="#64748b" stopOpacity="0.25" />
      </linearGradient>
    </defs>
    <rect
      x="1.5"
      y="1.5"
      width="33"
      height="33"
      rx="10"
      fill="url(#maos-chrome-core)"
      stroke="url(#maos-chrome-bezel)"
      strokeWidth="1.5"
    />
    <path
      d="M18 7.5L27 12.7V23.3L18 28.5L9 23.3V12.7L18 7.5Z"
      fill="none"
      stroke="url(#maos-chrome-inner)"
      strokeWidth="1.6"
      strokeLinejoin="round"
    />
    <path
      d="M18 12.2L22.8 15V20.6L18 23.4L13.2 20.6V15L18 12.2Z"
      fill="url(#maos-chrome-bezel)"
    />
  </svg>
);
