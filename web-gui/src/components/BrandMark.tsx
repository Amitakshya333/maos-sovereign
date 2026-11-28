import React from 'react';

export const BrandMark: React.FC<{ size?: number }> = ({ size = 24 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 32 32"
    fill="none"
    aria-label="MAOS Sovereign emblem"
    className="brand-mark"
  >
    <rect
      x="1.5"
      y="1.5"
      width="29"
      height="29"
      rx="8.5"
      className="brand-mark-frame"
      strokeWidth="1.5"
    />
    <path
      d="M16 6.8L24 11.4V20.6L16 25.2L8 20.6V11.4L16 6.8Z"
      className="brand-mark-outer"
      strokeWidth="1.5"
      strokeLinejoin="round"
    />
    <path
      d="M16 11.6L19.8 13.8V18.2L16 20.4L12.2 18.2V13.8L16 11.6Z"
      className="brand-mark-core"
    />
  </svg>
);
