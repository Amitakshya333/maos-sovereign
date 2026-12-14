import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  AlertCircleIcon,
  AtSignIcon,
  CheckIcon,
  ChevronDownIcon,
  CloseIcon,
  EvidenceIcon,
  PaperclipIcon,
  SendArrowIcon,
  StopSquareIcon,
} from '../components/icons';
import type { ConfiguredModelInfo } from '../types';
import {
  COMPOSER_SLASH_COMMANDS,
  buildComposerSubmission,
  detectAtMentionTrigger,
  detectSlashTrigger,
  fileBaseName,
  formatCodeModelBadge,
  getComposerAvailability,
  getContextualComposerHint,
  insertMentionChip,
  matchSlashCommands,
  mergeComposerContextFiles,
  normalizeCodePath,
  parseLeadingSlashCommand,
  rankMentionCandidates,
  removeMentionChip,
  shortCodeModelDisplayName,
  type ComposerSlashCommand,
  type TriggerSpan,
} from './codeWorkspaceModel';

const PinBadgeIcon: React.FC<{ size?: number }> = ({ size = 11 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.9"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M12 17v5" />
    <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />
  </svg>
);

export interface CodeSelectionContext {
  path: string;
  startLine: number;
  endLine: number;
  lineCount: number;
}

export interface CodeComposerProps {
  value?: string;
  onChangeValue?: (next: string) => void;
  attachedFiles?: string[];
  onChangeAttachedFiles?: (next: string[]) => void;
  files?: readonly string[];
  openFiles?: readonly string[];
  activeFile?: string | null;
  onFocusOpenFile?: (path: string) => void;
  onDismissOpenFile?: () => void;
  selection?: CodeSelectionContext | null;
  onClearSelection?: () => void;
  pinnedFiles?: readonly string[];
  onRemovePinnedFile?: (path: string) => void;
  onOpenFile?: (path: string) => void;
  hasRoot?: boolean;
  enabled?: boolean;
  isAdmin?: boolean;
  offline?: boolean;
  busy?: boolean;
  disabledReason?: string | null;
  textareaRef?: React.RefObject<HTMLTextAreaElement>;
  // Model & reasoning controls
  models?: readonly ConfiguredModelInfo[];
  selectedModelId?: string | null;
  residentModelId?: string | null;
  loadingModelId?: string | null;
  modelLabel?: string;
  modelError?: string | null;
  thinkingEnabled?: boolean;
  thinkingSupported?: boolean;
  onSelectModel?: (modelId: string | null) => void;
  onToggleThinking?: () => void;
  // Context usage ring
  contextUsedTokens?: number;
  contextWindowTokens?: number;
  // Actions
  onSend: (payload: {
    prompt: string;
    attachments: string[];
    slashCommand?: { command: ComposerSlashCommand; rest: string } | null;
  }) => void | Promise<void>;
  onCancel?: () => void;
  onSlashCommand?: (command: ComposerSlashCommand, rest: string) => void | Promise<void>;
}

const CONTEXT_RING_R = 7;
const CONTEXT_RING_C = 2 * Math.PI * CONTEXT_RING_R;

export const CodeComposer: React.FC<CodeComposerProps> = ({
  value,
  onChangeValue,
  attachedFiles,
  onChangeAttachedFiles,
  files = [],
  openFiles = [],
  activeFile = null,
  onFocusOpenFile,
  onDismissOpenFile,
  selection = null,
  onClearSelection,
  pinnedFiles = [],
  onRemovePinnedFile,
  onOpenFile,
  hasRoot = true,
  enabled = true,
  isAdmin = true,
  offline = false,
  busy = false,
  disabledReason: explicitDisabledReason = null,
  textareaRef: externalTextareaRef,
  models = [],
  selectedModelId = null,
  residentModelId = null,
  loadingModelId = null,
  modelLabel,
  modelError = null,
  thinkingEnabled = false,
  thinkingSupported = false,
  onSelectModel,
  onToggleThinking,
  contextUsedTokens = 0,
  contextWindowTokens = 0,
  onSend,
  onCancel,
  onSlashCommand,
}) => {
  const [internalDraft, setInternalDraft] = useState('');
  const [internalChips, setInternalChips] = useState<string[]>([]);
  const draft = value ?? internalDraft;
  const chips = attachedFiles ?? internalChips;

  const setDraft = (next: string) => {
    if (onChangeValue) onChangeValue(next);
    else setInternalDraft(next);
  };

  const setChips = (next: string[]) => {
    if (onChangeAttachedFiles) onChangeAttachedFiles(next);
    else setInternalChips(next);
  };

  const localTextareaRef = useRef<HTMLTextAreaElement>(null);
  const textareaRef = externalTextareaRef ?? localTextareaRef;
  const modelWrapRef = useRef<HTMLDivElement | null>(null);

  const [cursorPos, setCursorPos] = useState(draft.length);
  const [mentionForcedOpen, setMentionForcedOpen] = useState(false);
  const [popoverIndex, setPopoverIndex] = useState(0);
  const [modelMenuOpen, setModelMenuOpen] = useState(false);

  const availability = useMemo(() => {
    const base = getComposerAvailability({
      hasRoot,
      enabled,
      isAdmin,
      offline,
      modelLoading: loadingModelId !== null,
      sessionBusy: busy,
    });
    if (explicitDisabledReason) {
      return {
        disabled: true,
        canSend: false,
        reason: explicitDisabledReason,
      };
    }
    return base;
  }, [hasRoot, enabled, isAdmin, offline, loadingModelId, busy, explicitDisabledReason]);

  const mentionTrigger: TriggerSpan | null = useMemo(() => {
    const detected = detectAtMentionTrigger(draft, cursorPos);
    if (detected) return detected;
    if (mentionForcedOpen) {
      return { query: '', start: cursorPos, end: cursorPos };
    }
    return null;
  }, [draft, cursorPos, mentionForcedOpen]);

  const slashTrigger: TriggerSpan | null = useMemo(() => {
    if (mentionTrigger) return null;
    return detectSlashTrigger(draft, cursorPos);
  }, [draft, cursorPos, mentionTrigger]);

  const mentionCandidates = useMemo(() => {
    if (!mentionTrigger) return [];
    return rankMentionCandidates(files, mentionTrigger.query, {
      openPaths: openFiles,
      activePath: activeFile,
      excludePaths: chips,
      limit: 24,
    });
  }, [mentionTrigger, files, openFiles, activeFile, chips]);

  const slashCandidates = useMemo(() => {
    if (!slashTrigger) return [];
    return matchSlashCommands(slashTrigger.query);
  }, [slashTrigger]);

  const mentionOpen = mentionTrigger !== null && !availability.disabled;
  const slashOpen = slashTrigger !== null && !availability.disabled;

  useEffect(() => {
    setPopoverIndex(0);
  }, [mentionTrigger?.query, slashTrigger?.query, mentionOpen, slashOpen]);

  // Close model menu on outside click.
  useEffect(() => {
    if (!modelMenuOpen) return undefined;
    const onPointerDown = (e: PointerEvent) => {
      if (modelWrapRef.current && !modelWrapRef.current.contains(e.target as Node)) {
        setModelMenuOpen(false);
      }
    };
    window.addEventListener('pointerdown', onPointerDown);
    return () => window.removeEventListener('pointerdown', onPointerDown);
  }, [modelMenuOpen]);

  // Auto-grow textarea cleanly between 1 and 12 lines, then scroll.
  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    const computed = typeof window !== 'undefined' ? window.getComputedStyle(el) : null;
    const lineHeight = computed ? Number.parseFloat(computed.lineHeight) || 20 : 20;
    const padTop = computed ? Number.parseFloat(computed.paddingTop) || 0 : 0;
    const padBottom = computed ? Number.parseFloat(computed.paddingBottom) || 0 : 0;
    const minHeight = lineHeight + padTop + padBottom;
    const maxHeight = lineHeight * 12 + padTop + padBottom;
    const nextHeight = Math.max(minHeight, Math.min(el.scrollHeight, maxHeight));
    el.style.height = `${Math.round(nextHeight)}px`;
    el.style.overflowY = el.scrollHeight > maxHeight ? 'auto' : 'hidden';
  }, [draft, textareaRef]);

  const applyMentionSelection = (filePath: string) => {
    const trigger = mentionTrigger ?? { query: '', start: cursorPos, end: cursorPos };
    const next = insertMentionChip(draft, chips, trigger, filePath);
    setDraft(next.text);
    setChips(next.chips);
    setMentionForcedOpen(false);
    setCursorPos(next.cursorPos);
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(next.cursorPos, next.cursorPos);
      }
    });
  };

  const applySlashSelection = (cmd: ComposerSlashCommand) => {
    if (cmd.id === 'clear') {
      setDraft('');
      setChips([]);
      if (onSlashCommand) void onSlashCommand(cmd, '');
      return;
    }
    if (cmd.immediate && onSlashCommand) {
      setDraft('');
      void onSlashCommand(cmd, '');
      return;
    }
    const trigger = slashTrigger ?? { query: '', start: 0, end: draft.length };
    const before = draft.slice(0, trigger.start);
    const after = draft.slice(trigger.end);
    const nextText = `${before}${cmd.command} ${after.replace(/^\s+/, '')}`;
    const nextPos = before.length + cmd.command.length + 1;
    setDraft(nextText);
    setCursorPos(nextPos);
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(nextPos, nextPos);
      }
    });
  };

  const handleSubmit = () => {
    if (!availability.canSend || availability.disabled) return;
    const submission = buildComposerSubmission(draft, chips);
    if (!submission.prompt) return;

    const leadingSlash = parseLeadingSlashCommand(draft);
    if (leadingSlash?.command.id === 'clear') {
      setDraft('');
      setChips([]);
      if (onSlashCommand) void onSlashCommand(leadingSlash.command, leadingSlash.rest);
      return;
    }
    if (leadingSlash && leadingSlash.command.immediate && onSlashCommand) {
      setDraft('');
      void onSlashCommand(leadingSlash.command, leadingSlash.rest);
      return;
    }

    void onSend({
      prompt: submission.prompt,
      attachments: submission.attachments,
      slashCommand: leadingSlash,
    });
  };

  const mergedChips = useMemo(
    () => mergeComposerContextFiles(pinnedFiles, chips),
    [pinnedFiles, chips],
  );
  const activeNorm = activeFile ? normalizeCodePath(activeFile) : null;
  const showActiveFilePill = Boolean(
    activeFile && activeNorm && !mergedChips.some((c) => c.path === activeNorm),
  );

  const hasContextPills =
    showActiveFilePill ||
    Boolean(selection && selection.lineCount > 0) ||
    mergedChips.length > 0;

  const pct =
    contextWindowTokens > 0
      ? Math.max(0, Math.min(100, Math.round((contextUsedTokens / contextWindowTokens) * 100)))
      : 0;
  const dashOffset = CONTEXT_RING_C * (1 - pct / 100);
  const resolvedModelLabel =
    loadingModelId !== null
      ? 'Loading…'
      : modelLabel ?? formatCodeModelBadge({ selectedModelId, residentModelId });

  const hasSendableContent =
    draft.trim().length > 0 || chips.length > 0 || pinnedFiles.length > 0;

  const hintText = getContextualComposerHint({
    disabledReason: availability.reason,
    busy,
    mentionOpen,
    slashOpen,
  });

  return (
    <div className="code-composer-shell" data-testid="code-composer-shell">
      {mentionOpen && (
        <div
          className="code-composer-popover"
          role="listbox"
          aria-label="Mention files"
          data-testid="code-file-popover"
        >
          <div className="code-composer-pop-head">
            <span>Attach file context</span>
            <span className="code-composer-pop-hint">open tabs shown first</span>
          </div>
          {mentionCandidates.length === 0 ? (
            <div className="code-file-empty">
              {files.length === 0 ? 'No files indexed in workspace' : 'No matching files'}
            </div>
          ) : (
            mentionCandidates.map((cand, idx) => (
              <button
                key={cand.path}
                type="button"
                role="option"
                aria-selected={idx === popoverIndex}
                className={`code-file-opt${idx === popoverIndex ? ' active' : ''}`}
                onMouseDown={(e) => {
                  e.preventDefault();
                  applyMentionSelection(cand.path);
                }}
                onMouseEnter={() => setPopoverIndex(idx)}
              >
                <span className="code-file-opt-main">
                  <EvidenceIcon size={13} />
                  <span className="code-file-opt-name">{fileBaseName(cand.path)}</span>
                  <span className="code-file-opt-path">{cand.path}</span>
                </span>
                {cand.isOpen && (
                  <span className="code-file-opt-tag">
                    {cand.isActive ? 'active tab' : 'open'}
                  </span>
                )}
              </button>
            ))
          )}
        </div>
      )}

      {slashOpen && (
        <div
          className="code-composer-popover"
          role="listbox"
          aria-label="Slash commands"
          data-testid="code-slash-popover"
        >
          <div className="code-composer-pop-head">
            <span>Commands</span>
            <span className="code-composer-pop-hint">Tab or Enter to insert</span>
          </div>
          {slashCandidates.length === 0 ? (
            <div className="code-file-empty">
              No matching command ({COMPOSER_SLASH_COMMANDS.map((c) => c.command).join(', ')})
            </div>
          ) : (
            slashCandidates.map((cmd, idx) => (
              <button
                key={cmd.id}
                type="button"
                role="option"
                aria-selected={idx === popoverIndex}
                className={`code-slash-opt${idx === popoverIndex ? ' active' : ''}`}
                onMouseDown={(e) => {
                  e.preventDefault();
                  applySlashSelection(cmd);
                }}
                onMouseEnter={() => setPopoverIndex(idx)}
                data-testid={`code-slash-${cmd.id}`}
              >
                <span className="code-slash-cmd">{cmd.command}</span>
                <span className="code-slash-desc">{cmd.description}</span>
              </button>
            ))
          )}
        </div>
      )}

      {hasContextPills && (
        <div className="code-composer-context-row" data-testid="code-composer-context-row">
          {showActiveFilePill && activeFile && (
            <span className="code-ctx-pill is-open" title={`Active file: ${activeFile}`}>
              <button
                type="button"
                className="code-ctx-pill-btn"
                onClick={() => (onFocusOpenFile ?? onOpenFile)?.(activeFile)}
              >
                <EvidenceIcon size={12} />
                <span>{fileBaseName(activeFile)}</span>
                <span className="code-ctx-tag">open</span>
              </button>
              {onDismissOpenFile && (
                <button
                  type="button"
                  className="code-ctx-remove"
                  aria-label={`Remove open file context ${activeFile}`}
                  onClick={onDismissOpenFile}
                >
                  <CloseIcon size={11} />
                </button>
              )}
            </span>
          )}

          {selection && selection.lineCount > 0 && (
            <span
              className="code-ctx-pill is-selection"
              title={`${selection.path}:${selection.startLine}-${selection.endLine}`}
              data-testid="code-selection-pill"
            >
              <span>
                {selection.lineCount} {selection.lineCount === 1 ? 'line' : 'lines'} from{' '}
                {fileBaseName(selection.path)}
              </span>
              {onClearSelection && (
                <button
                  type="button"
                  className="code-ctx-remove"
                  aria-label="Clear selection context"
                  onClick={onClearSelection}
                >
                  <CloseIcon size={11} />
                </button>
              )}
            </span>
          )}

          {mergedChips.map((chip) => {
            const base = fileBaseName(chip.path);
            return (
              <span
                key={`ctx:${chip.path}`}
                className={`code-ctx-pill ${chip.pinned ? 'is-pinned' : 'is-mention'}`}
                title={chip.path}
                data-testid={
                  chip.mentioned ? `code-mention-chip-${base}` : `code-pinned-chip-${base}`
                }
              >
                <button
                  type="button"
                  className="code-ctx-pill-btn"
                  onClick={() => onOpenFile?.(chip.path)}
                >
                  {chip.pinned ? <PinBadgeIcon size={11} /> : <AtSignIcon size={12} />}
                  <span>{base}</span>
                  {chip.pinned && <span className="code-ctx-tag">pinned</span>}
                </button>
                <button
                  type="button"
                  className="code-ctx-remove"
                  aria-label={`Remove ${chip.path}`}
                  onClick={() => {
                    if (chip.pinned) onRemovePinnedFile?.(chip.path);
                    if (chip.mentioned) setChips(removeMentionChip(chips, chip.path));
                  }}
                >
                  <CloseIcon size={11} />
                </button>
              </span>
            );
          })}
        </div>
      )}

      <div
        className={`code-composer-card${availability.disabled ? ' is-disabled' : ''}${
          busy ? ' is-busy' : ''
        }`}
      >
        <textarea
          ref={textareaRef}
          className="code-composer-textarea"
          value={draft}
          disabled={availability.disabled}
          rows={1}
          aria-label="Code prompt"
          data-testid="code-composer-input"
          placeholder={
            availability.disabled && availability.reason
              ? availability.reason
              : activeFile
                ? `Ask about ${fileBaseName(activeFile)} or describe a change…`
                : 'Describe the change to make… (@ file, / command)'
          }
          onChange={(e) => {
            setDraft(e.target.value);
            setCursorPos(e.target.selectionStart ?? e.target.value.length);
            if (mentionForcedOpen && !e.target.value.includes('@')) {
              setMentionForcedOpen(false);
            }
          }}
          onSelect={(e) => {
            const target = e.currentTarget;
            setCursorPos(target.selectionStart ?? target.value.length);
          }}
          onKeyDown={(e) => {
            if (mentionOpen) {
              if (e.key === 'Escape') {
                e.preventDefault();
                setMentionForcedOpen(false);
                return;
              }
              if (mentionCandidates.length > 0) {
                if (e.key === 'ArrowDown') {
                  e.preventDefault();
                  setPopoverIndex((i) => (i + 1) % mentionCandidates.length);
                  return;
                }
                if (e.key === 'ArrowUp') {
                  e.preventDefault();
                  setPopoverIndex(
                    (i) => (i - 1 + mentionCandidates.length) % mentionCandidates.length,
                  );
                  return;
                }
                if (e.key === 'Enter' || e.key === 'Tab') {
                  e.preventDefault();
                  const chosen = mentionCandidates[popoverIndex];
                  if (chosen) applyMentionSelection(chosen.path);
                  return;
                }
              }
            }

            if (slashOpen) {
              if (e.key === 'Escape') {
                e.preventDefault();
                setDraft('');
                return;
              }
              if (slashCandidates.length > 0) {
                if (e.key === 'ArrowDown') {
                  e.preventDefault();
                  setPopoverIndex((i) => (i + 1) % slashCandidates.length);
                  return;
                }
                if (e.key === 'ArrowUp') {
                  e.preventDefault();
                  setPopoverIndex(
                    (i) => (i - 1 + slashCandidates.length) % slashCandidates.length,
                  );
                  return;
                }
                if (e.key === 'Enter' || e.key === 'Tab') {
                  e.preventDefault();
                  const chosen = slashCandidates[popoverIndex];
                  if (chosen) applySlashSelection(chosen);
                  return;
                }
              }
            }

            if (e.key === 'Escape') {
              e.preventDefault();
              e.currentTarget.blur();
              return;
            }

            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              handleSubmit();
            }
          }}
        />

        <div className="code-composer-bottom">
          <div className="code-composer-bottom-left">
            <button
              type="button"
              className={`code-composer-tool-btn${mentionForcedOpen ? ' is-active' : ''}`}
              disabled={availability.disabled}
              aria-label="Attach file (@)"
              title="Attach file (@)"
              onClick={() => {
                setMentionForcedOpen((v) => !v);
                textareaRef.current?.focus();
              }}
              data-testid="code-attach-btn"
            >
              <PaperclipIcon size={14} />
            </button>

            <div ref={modelWrapRef} className="composer-model-controls">
              <button
                type="button"
                className={`cw-model-chip${selectedModelId !== null ? ' pinned' : ''}`}
                disabled={busy || loadingModelId !== null || models.length === 0}
                aria-expanded={modelMenuOpen}
                aria-haspopup="menu"
                aria-label="Choose model"
                title="Choose code model"
                onClick={() => {
                  if (models.length > 0) setModelMenuOpen((v) => !v);
                }}
                data-testid="model-chip-btn"
              >
                <span className="cw-model-chip-dot" aria-hidden="true" />
                <span>{resolvedModelLabel}</span>
                {models.length > 0 && (
                  <span className="cw-model-caret" aria-hidden="true">
                    <ChevronDownIcon size={13} />
                  </span>
                )}
              </button>

              {modelMenuOpen && models.length > 0 && onSelectModel && (
                <div
                  className="cw-model-popover pos-up align-left"
                  role="menu"
                  aria-label="Models"
                >
                  <div className="cw-model-pop-head">Code model</div>
                  <button
                    type="button"
                    role="menuitemradio"
                    aria-checked={selectedModelId === null}
                    className={`cw-model-opt${selectedModelId === null ? ' active' : ''}`}
                    onClick={() => {
                      onSelectModel(null);
                      setModelMenuOpen(false);
                    }}
                  >
                    <div className="cw-model-opt-main">
                      <span className="cw-model-opt-name">Auto</span>
                      <span className="cw-model-opt-sub">Resident workspace model</span>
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
                    const isResident = residentModelId === m.id || m.resident;
                    const isLoading = loadingModelId === m.id;
                    return (
                      <button
                        key={m.id}
                        type="button"
                        role="menuitemradio"
                        aria-checked={isSelected}
                        disabled={busy || loadingModelId !== null || m.available === false}
                        className={`cw-model-opt${isSelected ? ' active' : ''}`}
                        onClick={() => {
                          onSelectModel(m.id);
                          setModelMenuOpen(false);
                        }}
                      >
                        <span
                          className={`composer-model-dot${
                            isLoading ? ' loading' : isResident ? ' resident' : ''
                          }`}
                          aria-hidden="true"
                        />
                        <div className="cw-model-opt-main">
                          <span className="cw-model-opt-name">{shortCodeModelDisplayName(m.id)}</span>
                          <span className="cw-model-opt-sub font-mono">
                            {m.id}
                            {isResident ? ' · loaded' : ''}
                            {m.available === false ? ' · missing' : ''}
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
                </div>
              )}
            </div>

            {onToggleThinking && (
              <button
                type="button"
                className={`code-think-toggle${thinkingEnabled ? ' is-active' : ''}`}
                disabled={!thinkingSupported || busy || loadingModelId !== null}
                aria-pressed={thinkingEnabled}
                aria-label="Toggle deeper reasoning"
                title={
                  !thinkingSupported
                    ? 'Reasoning is not supported by the loaded model'
                    : thinkingEnabled
                      ? 'Deeper reasoning enabled'
                      : 'Enable deeper reasoning'
                }
                onClick={onToggleThinking}
                data-testid="thinking-toggle-btn"
              >
                Think
              </button>
            )}
          </div>

          <div className="code-composer-bottom-right">
            <div
              className="code-ctx-meter"
              title={
                contextWindowTokens > 0
                  ? `Context ${pct}% (${contextUsedTokens.toLocaleString()} / ${contextWindowTokens.toLocaleString()} tokens)`
                  : 'Context usage'
              }
              aria-label={`Context usage ${pct}%`}
              data-testid="code-context-meter"
            >
              <svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true">
                <circle
                  className="code-ctx-meter-track"
                  cx="10"
                  cy="10"
                  r={CONTEXT_RING_R}
                />
                <circle
                  className={`code-ctx-meter-fill${pct >= 85 ? ' is-high' : ''}`}
                  cx="10"
                  cy="10"
                  r={CONTEXT_RING_R}
                  strokeDasharray={CONTEXT_RING_C}
                  strokeDashoffset={dashOffset}
                />
              </svg>
              {contextWindowTokens > 0 && (
                <span className="code-ctx-meter-pct">{pct}%</span>
              )}
            </div>

            {busy && onCancel ? (
              <button
                type="button"
                className="code-btn code-btn-danger code-composer-send-btn"
                onClick={onCancel}
                aria-label="Stop running response"
                title="Stop"
                data-testid="code-cancel-btn"
              >
                <StopSquareIcon size={13} />
                Stop
              </button>
            ) : (
              <button
                type="button"
                className="code-btn code-btn-primary code-composer-send-btn"
                disabled={availability.disabled || !availability.canSend || !hasSendableContent}
                onClick={handleSubmit}
                aria-label={availability.reason ?? 'Send message'}
                title={availability.reason ?? 'Send (Enter)'}
                data-testid="code-send-btn"
              >
                <SendArrowIcon size={14} />
                Send
              </button>
            )}
          </div>
        </div>
      </div>

      <div className="code-composer-footer-row">
        {availability.reason ? (
          <span
            className="code-composer-disabled-reason"
            role="status"
            data-testid="code-composer-disabled-reason"
          >
            <AlertCircleIcon size={12} />
            <span>{availability.reason}</span>
          </span>
        ) : (
          <span className="code-composer-hint" data-testid="code-composer-hint">
            {hintText}
          </span>
        )}
        {modelError && (
          <span className="composer-model-err" role="status">
            {modelError}
          </span>
        )}
      </div>
    </div>
  );
};
