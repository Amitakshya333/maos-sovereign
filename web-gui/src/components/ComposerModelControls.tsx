// DESIGN.md D2 & D6: Model chip on header / composer shows clean "Auto"
// (or short name when user pins one). Raw model IDs live strictly inside the popover.
import React, { useEffect, useRef, useState } from 'react';
import type { ConfiguredModelInfo } from '../types';
import { CheckIcon, ChevronDownIcon } from './icons';

export interface ComposerModelControlsProps {
  models: ConfiguredModelInfo[];
  modelResident: string | null;
  selectedModelId: string | null;
  loadingModelId: string | null;
  enableThinking: boolean;
  onSelectModel: (modelId: string | null) => void;
  onToggleThinking: () => void;
  disabled?: boolean;
  compact?: boolean;
  modelError?: string | null;
}

function shortModelLabel(id: string): string {
  const low = id.toLowerCase();
  if (low.includes('gemma')) {
    const size = low.match(/e\d+b/)?.[0];
    return size ? `Gemma 4 ${size.toUpperCase()}` : 'Gemma 4';
  }
  if (low === 'qwen2.5-7b-instruct') return 'Qwen 2.5 7B';
  if (low === 'qwen2.5-coder-7b') return 'Qwen Coder 7B';
  if (low === 'qwen2.5-vl-7b') return 'Qwen VL 7B';
  return id;
}

export const ComposerModelControls: React.FC<ComposerModelControlsProps> = ({
  models,
  modelResident,
  selectedModelId,
  loadingModelId,
  enableThinking,
  onSelectModel,
  onToggleThinking,
  disabled = false,
  compact = false,
  modelError = null,
}) => {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onDoc);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDoc);
      window.removeEventListener('keydown', onKey);
    };
  }, [open]);

  if (models.length === 0) return null;

  const hasAnyThinkingModel = models.some((m) => Boolean(m.supports_thinking));
  const pillLabel =
    loadingModelId !== null
      ? 'Loading…'
      : selectedModelId
        ? shortModelLabel(selectedModelId)
        : 'Auto';

  return (
    <div
      ref={wrapRef}
      className={compact ? 'composer-model-controls compact' : 'composer-model-controls'}
    >
      <button
        type="button"
        className={`cw-model-chip ${selectedModelId !== null ? 'pinned' : ''}`}
        disabled={disabled || loadingModelId !== null}
        aria-expanded={open}
        aria-haspopup="menu"
        aria-label="Choose model"
        title="Choose model or switch Auto mode"
        onClick={() => setOpen((v) => !v)}
        data-testid="model-chip-btn"
      >
        <span className="cw-model-chip-dot" aria-hidden="true" />
        <span>{pillLabel}</span>
        {enableThinking && <span className="cw-model-think-tag">· Think</span>}
        <span className="cw-model-caret" aria-hidden="true">
                <ChevronDownIcon size={13} />
              </span>
      </button>

      {open && (
        <div className="cw-model-popover" role="menu" aria-label="Models">
          <div className="cw-model-pop-head">Model selection</div>
          <button
            type="button"
            role="menuitemradio"
            aria-checked={selectedModelId === null}
            className={`cw-model-opt ${selectedModelId === null ? 'active' : ''}`}
            onClick={() => {
              onSelectModel(null);
              setOpen(false);
            }}
          >
            <div className="cw-model-opt-main">
              <span className="cw-model-opt-name">Auto</span>
              <span className="cw-model-opt-sub">Pick best local model for each step</span>
            </div>
            {selectedModelId === null && (
              <span className="cw-model-check">
                <CheckIcon size={14} />
              </span>
            )}
          </button>

          <div className="cw-model-pop-sep" />

          {models.map((m) => {
            const isSelected = selectedModelId === m.id;
            const isResident = modelResident === m.id || m.resident;
            const isLoading = loadingModelId === m.id;
            return (
              <button
                key={m.id}
                type="button"
                role="menuitemradio"
                aria-checked={isSelected}
                disabled={disabled || loadingModelId !== null}
                className={`cw-model-opt ${isSelected ? 'active' : ''}`}
                data-testid={`model-switch-${m.id}`}
                onClick={() => {
                  onSelectModel(m.id);
                  setOpen(false);
                }}
              >
                <span
                  className={`composer-model-dot ${
                    isLoading ? 'loading' : isResident ? 'resident' : ''
                  }`}
                  aria-hidden="true"
                />
                <div className="cw-model-opt-main">
                  <span className="cw-model-opt-name">{shortModelLabel(m.id)}</span>
                  <span className="cw-model-opt-sub font-mono">
                    {m.id} · {m.role}
                    {isResident ? ' · loaded' : ''}
                  </span>
                </div>
                {isSelected && (
                  <span className="cw-model-check">
                    <CheckIcon size={14} />
                  </span>
                )}
              </button>
            );
          })}

              <div className="cw-model-pop-sep" />
              <button
                type="button"
                role="menuitemcheckbox"
                aria-checked={enableThinking}
                className={`cw-model-opt ${enableThinking ? 'active' : ''}`}
                data-testid="thinking-toggle-btn"
                disabled={!hasAnyThinkingModel}
                onClick={onToggleThinking}
              >
                <div className="cw-model-opt-main">
                  <span className="cw-model-opt-name">Deeper reasoning</span>
                  <span className="cw-model-opt-sub">
                    {!hasAnyThinkingModel
                      ? 'Requires a thinking-capable local model (e.g. Gemma 4)'
                      : enableThinking
                        ? 'Enabled (shown inside Steps)'
                        : 'Enable step-by-step reasoning'}
                  </span>
                </div>
                <span className={`cw-switch ${enableThinking ? 'on' : ''}`}>
                  {enableThinking ? 'On' : 'Off'}
                </span>
              </button>
        </div>
      )}

      {modelError && (
        <span className="composer-model-err" role="status">
          {modelError}
        </span>
      )}
    </div>
  );
};
