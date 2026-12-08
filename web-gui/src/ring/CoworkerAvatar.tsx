// DESIGN.md D4: Coworker "ring token" avatar — rounded square, soft radial gradient
// across 16 palette swatches, inner hairline ring (pulses when working),
// 5 crisp role glyphs or 2-letter monogram fallback, and list badges.
import React from 'react';
import type { AvatarGlyph } from './ringTypes';

export const AVATAR_SWATCHES = [
  'teal',
  'cyan',
  'sky',
  'blue',
  'indigo',
  'violet',
  'purple',
  'fuchsia',
  'pink',
  'rose',
  'red',
  'orange',
  'amber',
  'lime',
  'emerald',
  'slate',
] as const;

export type AvatarSwatch = (typeof AVATAR_SWATCHES)[number];

export const AVATAR_GLYPHS: readonly AvatarGlyph[] = [
  'analyst',
  'monitor',
  'writer',
  'librarian',
  'specialist',
  'monogram',
];

export type AvatarSize = 20 | 28 | 44 | 96;

export interface CoworkerAvatarProps {
  name: string;
  initials: string;
  color?: string;
  glyph?: AvatarGlyph;
  size?: AvatarSize;
  working?: boolean;
  unread?: boolean;
  needsYou?: boolean;
  className?: string;
}

export function normalizeSwatch(color?: string): AvatarSwatch {
  if (color && (AVATAR_SWATCHES as readonly string[]).includes(color)) {
    return color as AvatarSwatch;
  }
  return 'slate';
}

function GlyphSvg({ glyph, size }: { glyph: AvatarGlyph; size: number }) {
  const stroke = size >= 44 ? 1.9 : 2.1;
  if (glyph === 'analyst') {
    // ▲ calm geometric delta / chart glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <polygon points="12 5 20 19 4 19" />
      </svg>
    );
  }
  if (glyph === 'monitor') {
    // ◉ radar ring target glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} aria-hidden="true">
        <circle cx="12" cy="12" r="8" />
        <circle cx="12" cy="12" r="3" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  if (glyph === 'writer') {
    // ✎ nib / pen glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M12 19l7-7 3 3-7 7-3-3z" />
        <path d="M18 13l-1.5-7.5L2 2l3.5 14.5L13 18l5-5z" />
      </svg>
    );
  }
  if (glyph === 'librarian') {
    // ❏ layered stack glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <rect x="7" y="4" width="13" height="13" rx="2.5" />
        <path d="M4 8v10a2 2 0 0 0 2 2h10" />
      </svg>
    );
  }
  // specialist ✦ 4-point spark glyph
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 3l2.2 6.8L21 12l-6.8 2.2L12 21l-2.2-6.8L3 12l6.8-2.2L12 3z" />
    </svg>
  );
}

export function AvatarGlyphButtonIcon({
  glyph,
  initials,
  size = 16,
}: {
  glyph: AvatarGlyph;
  initials: string;
  size?: number;
}) {
  if (glyph === 'monogram') {
    return (
      <span className="cw-glyph-monogram-ic" aria-hidden="true">
        {initials}
      </span>
    );
  }
  return <GlyphSvg glyph={glyph} size={size} />;
}

export const CoworkerAvatar: React.FC<CoworkerAvatarProps> = ({
  name,
  initials,
  color,
  glyph = 'monogram',
  size = 44,
  working = false,
  unread = false,
  needsYou = false,
  className = '',
}) => {
  const swatch = normalizeSwatch(color);
  const iconSize = size === 20 ? 11 : size === 28 ? 14 : size === 44 ? 20 : 40;
  const sizeClass =
    size === 20
      ? 'cw-rt-20'
      : size === 28
        ? 'cw-rt-28'
        : size === 96
          ? 'cw-rt-96'
          : 'cw-rt-44';

  return (
    <span
      className={`cw-ring-token ${sizeClass} cw-swatch-${swatch} ${working ? 'is-working' : ''} ${className}`.trim()}
      aria-label={`${name} avatar`}
    >
      <span className="cw-ring-inner" aria-hidden="true" />
      <span className="cw-ring-face" aria-hidden="true">
        {glyph !== 'monogram' ? (
          <GlyphSvg glyph={glyph} size={iconSize} />
        ) : (
          <span className="cw-ring-monogram">{initials}</span>
        )}
      </span>
      {working && (
        <span className="cw-avatar-working-dots" aria-hidden="true">
          <i />
          <i />
          <i />
        </span>
      )}
      {!working && needsYou && (
        <span className="cw-avatar-dot cw-dot-needs-you" aria-hidden="true" />
      )}
      {!working && !needsYou && unread && (
        <span className="cw-avatar-dot cw-dot-unread" aria-hidden="true" />
      )}
    </span>
  );
};
