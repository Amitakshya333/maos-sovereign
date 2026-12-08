import React from 'react';
import type { ConfiguredModelInfo } from '../types';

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
  if (low === 'gemma4:e2b') return 'Gemma 4 E2B';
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
  if (models.length === 0) return null;

  const hasAnyThinkingModel = models.some((m) => Boolean(m.supports_thinking));
  const activeEntry = selectedModelId
    ? models.find((m) => m.id === selectedModelId) ?? null
    : models.find((m) => m.resident) ?? models[0] ?? null;
  const activeSupportsThinking = Boolean(activeEntry?.supports_thinking);
  const thinkingTarget = models.find((m) => m.supports_thinking);

  const thinkTitle = enableThinking
    ? 'Extra thinking enabled — click to disable'
    : activeSupportsThinking
      ? 'Enable extra thinking for deeper step-by-step reasoning'
      : thinkingTarget
        ? `Enable extra thinking (switches to ${shortModelLabel(thinkingTarget.id)})`
        : 'Current model does not support thinking mode';

  return (
    <div className={compact ? 'composer-model-controls compact' : 'composer-model-controls'}>
      <div className="composer-model-switch" role="group" aria-label="Model switcher">
        <button
          type="button"
          className={`composer-model-pill ${selectedModelId === null ? 'active' : ''}`}
          disabled={disabled || loadingModelId !== null}
          onClick={() => onSelectModel(null)}
          title="Auto-select configured model by task role (Reasoning / Code / Vision)"
        >
          Auto
        </button>
        {models.map((m) => {
          const isSelected = selectedModelId === m.id;
          const isResident = modelResident === m.id || m.resident;
          const isLoading = loadingModelId === m.id;
          return (
            <button
              key={m.id}
              type="button"
              className={`composer-model-pill ${isSelected ? 'active' : ''}`}
              disabled={disabled || loadingModelId !== null}
              onClick={() => onSelectModel(m.id)}
              title={`${m.id} (${m.role})${m.supports_thinking ? ' · thinking-capable' : ''}${isResident ? ' · loaded in VRAM' : ''}`}
              aria-pressed={isSelected}
              data-testid={`model-switch-${m.id}`}
            >
              <span
                className={`composer-model-dot ${
                  isLoading ? 'loading' : isResident ? 'resident' : ''
                }`}
                aria-hidden="true"
              />
              <span>{isLoading ? 'Loading…' : shortModelLabel(m.id)}</span>
            </button>
          );
        })}
      </div>

      {hasAnyThinkingModel && (
        <button
          type="button"
          className={`composer-think-btn ${enableThinking ? 'active' : ''}`}
          disabled={disabled || loadingModelId !== null}
          onClick={onToggleThinking}
          aria-pressed={enableThinking}
          title={thinkTitle}
          data-testid="thinking-toggle-btn"
        >
          <svg
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M9.5 2A2.5 2.5 0 0 1 12 4.5v15a2.5 2.5 0 0 1-4.96.44 2.5 2.5 0 0 1-2.96-3.08 3 3 0 0 1-.34-5.58 2.5 2.5 0 0 1 1.32-4.24 2.5 2.5 0 0 1 1.98-3A2.5 2.5 0 0 1 9.5 2Z" />
            <path d="M14.5 2A2.5 2.5 0 0 0 12 4.5v15a2.5 2.5 0 0 0 4.96.44 2.5 2.5 0 0 0 2.96-3.08 3 3 0 0 0 .34-5.58 2.5 2.5 0 0 0-1.32-4.24 2.5 2.5 0 0 0-1.98-3A2.5 2.5 0 0 0 14.5 2Z" />
          </svg>
          <span>{compact ? 'Think' : enableThinking ? 'Thinking ON' : 'Thinking'}</span>
        </button>
      )}

      {modelError && (
        <span className="composer-model-err" role="status">
          {modelError}
        </span>
      )}
    </div>
  );
};
