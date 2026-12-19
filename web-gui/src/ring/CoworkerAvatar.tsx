// DESIGN.md D4: Coworker avatar — renders the 128x128 supersampled head-only
// VISI face snapshot over a soft transparent radial glow, with badge dots for
// working / needsYou / unread. Falls back to the MAOS rounded-square ring token
// only when WebGL snapshots are unavailable.
import React, { type CSSProperties } from 'react';
import type { AvatarGlyph } from './ringTypes';
import { useVisiLook, visiColorToken } from '../visi/visiPrefs';
import { useVisiSnapshot } from '../visi/visiSnapshots';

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
  coworkerId?: string;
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
  const stroke = 1.5;
  if (glyph === 'analyst') {
    // delta / chart glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <polygon points="12 5 20 19 4 19" />
      </svg>
    );
  }
  if (glyph === 'monitor') {
    // mode / target glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} aria-hidden="true">
        <circle cx="12" cy="12" r="8" />
        <circle cx="12" cy="12" r="3" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  if (glyph === 'writer') {
    // pen glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M12 19l7-7 3 3-7 7-3-3z" />
        <path d="M18 13l-1.5-7.5L2 2l3.5 14.5L13 18l5-5z" />
      </svg>
    );
  }
  if (glyph === 'librarian') {
    // stack glyph
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={stroke} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <rect x="7" y="4" width="13" height="13" rx="2.5" />
        <path d="M4 8v10a2 2 0 0 0 2 2h10" />
      </svg>
    );
  }
  // specialist glyph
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

const FACE_IMG_STYLE: CSSProperties = {
  width: '100%',
  height: '100%',
  objectFit: 'contain',
  display: 'block',
  pointerEvents: 'none',
};

export const CoworkerAvatar: React.FC<CoworkerAvatarProps> = ({
  coworkerId,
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
  const effectiveId = coworkerId ?? name.toLowerCase().trim();
  const look = useVisiLook(effectiveId);
  const snapshotUrl = useVisiSnapshot(
    working && look.reaction !== 'still' ? { ...look, form: 'ball' } : look,
  );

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

  const badges = (
    <>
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
    </>
  );

  if (snapshotUrl) {
    const glowToken = visiColorToken(look.color);
    const wrapStyle: CSSProperties = {
      position: 'relative',
      display: 'inline-flex',
      alignItems: 'center',
      justifyContent: 'center',
      flexShrink: 0,
      width: size,
      height: size,
      borderRadius: '999px',
      background: glowToken
        ? `radial-gradient(circle, color-mix(in srgb, ${glowToken} 18%, transparent) 0%, transparent 72%)`
        : 'transparent',
      userSelect: 'none',
    };
    return (
      <span
        className={`cw-visi-avatar ${sizeClass} ${working ? 'is-working' : ''} ${className}`.trim()}
        style={wrapStyle}
        aria-label={`${name} avatar`}
        data-visi-avatar="true"
      >
        <img
          src={snapshotUrl}
          alt=""
          aria-hidden="true"
          draggable={false}
          style={FACE_IMG_STYLE}
        />
        {badges}
      </span>
    );
  }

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
      {badges}
    </span>
  );
};
