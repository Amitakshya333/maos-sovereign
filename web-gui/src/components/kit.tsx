import React, { useEffect, useId, useRef, useState } from 'react';

function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

export type Tone = 'ok' | 'warn' | 'bad' | 'info' | 'muted';

/* ==========================================================================
   Kbd
   ========================================================================== */

export interface KbdProps {
  children: React.ReactNode;
  className?: string;
  testId?: string;
}

export function Kbd({ children, className, testId }: KbdProps): React.ReactElement {
  return (
    <kbd className={cx('dk-kbd', className)} data-testid={testId}>
      {children}
    </kbd>
  );
}

/* ==========================================================================
   StatusDot & Badge
   ========================================================================== */

export interface StatusDotProps {
  tone?: Tone;
  pulse?: boolean;
  label?: string;
  className?: string;
  testId?: string;
}

export function StatusDot({
  tone = 'muted',
  pulse = false,
  label,
  className,
  testId,
}: StatusDotProps): React.ReactElement {
  return (
    <span
      className={cx('dk-dot', `dk-dot--${tone}`, pulse && 'dk-dot--pulse', className)}
      role={label ? 'status' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      data-testid={testId}
    />
  );
}

export interface BadgeProps {
  tone?: Tone;
  dot?: boolean;
  pulse?: boolean;
  children: React.ReactNode;
  className?: string;
  testId?: string;
}

export function Badge({
  tone = 'muted',
  dot = false,
  pulse = false,
  children,
  className,
  testId,
}: BadgeProps): React.ReactElement {
  return (
    <span className={cx('dk-badge', `dk-badge--${tone}`, className)} data-testid={testId}>
      {dot ? <StatusDot tone={tone} pulse={pulse} /> : null}
      {children}
    </span>
  );
}

/* ==========================================================================
   PageFrame
   ========================================================================== */

export interface PageFrameProps {
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  actions?: React.ReactNode;
  tabs?: React.ReactNode;
  wide?: boolean;
  testId?: string;
  className?: string;
  children: React.ReactNode;
}

export function PageFrame({
  title,
  subtitle,
  actions,
  tabs,
  wide = false,
  testId,
  className,
  children,
}: PageFrameProps): React.ReactElement {
  return (
    <section
      className={cx('dk-page', wide && 'dk-page--wide', className)}
      data-testid={testId}
    >
      <header className={cx('dk-page-header', Boolean(tabs) && 'dk-page-header--with-tabs')}>
        <div className="dk-page-header-inner">
          <div className="dk-page-heading">
            <h1 className="dk-page-title">{title}</h1>
            {subtitle !== undefined && subtitle !== null && subtitle !== '' ? (
              <p className="dk-page-subtitle">{subtitle}</p>
            ) : null}
          </div>
          {actions ? <div className="dk-page-actions">{actions}</div> : null}
        </div>
        {tabs ? <div className="dk-page-tabs">{tabs}</div> : null}
      </header>
      <div className="dk-page-body">
        <div className="dk-page-body-inner">{children}</div>
      </div>
    </section>
  );
}

/* ==========================================================================
   Button & IconButton
   ========================================================================== */

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger';
export type ButtonSize = 'sm' | 'md';

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  kbd?: string;
  icon?: React.ReactNode;
  trailing?: React.ReactNode;
  loading?: boolean;
  testId?: string;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    variant = 'secondary',
    size = 'md',
    kbd,
    icon,
    trailing,
    loading = false,
    disabled = false,
    type = 'button',
    className,
    testId,
    children,
    ...rest
  },
  ref,
) {
  const isDisabled = disabled || loading;
  return (
    <button
      ref={ref}
      type={type}
      disabled={isDisabled}
      aria-busy={loading || undefined}
      data-testid={testId}
      className={cx('dk-btn', `dk-btn--${variant}`, `dk-btn--${size}`, className)}
      {...rest}
    >
      {loading ? (
        <StatusDot tone={variant === 'primary' ? 'muted' : 'info'} pulse />
      ) : icon ? (
        <span className="dk-btn-icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <span className="dk-btn-label">{children}</span>
      {trailing}
      {kbd ? <Kbd>{kbd}</Kbd> : null}
    </button>
  );
});

export type IconButtonSize = 'sm' | 'md' | 'lg';

export interface IconButtonProps
  extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label'> {
  label: string;
  size?: IconButtonSize;
  active?: boolean;
  kbd?: string;
  testId?: string;
}

export const IconButton = React.forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  {
    label,
    size = 'md',
    active = false,
    kbd,
    type = 'button',
    className,
    title,
    testId,
    children,
    ...rest
  },
  ref,
) {
  const tooltip = title ?? (kbd ? `${label} (${kbd})` : label);
  return (
    <button
      ref={ref}
      type={type}
      aria-label={label}
      aria-pressed={active || undefined}
      title={tooltip}
      data-testid={testId}
      className={cx(
        'dk-icon-btn',
        `dk-icon-btn--${size}`,
        active && 'dk-icon-btn--active',
        className,
      )}
      {...rest}
    >
      {children}
    </button>
  );
});

/* ==========================================================================
   Input, Textarea, Select
   ========================================================================== */

export interface InputProps extends React.InputHTMLAttributes<HTMLInputElement> {
  error?: boolean | string;
  mono?: boolean;
  testId?: string;
}

export const Input = React.forwardRef<HTMLInputElement, InputProps>(function Input(
  { error, mono = false, className, testId, id, 'aria-describedby': ariaDescribedBy, ...rest },
  ref,
) {
  const autoErrId = useId();
  const hasError = Boolean(error);
  const errorText = typeof error === 'string' && error.length > 0 ? error : undefined;
  const errId = errorText ? `${id ?? autoErrId}-err` : undefined;
  const inputEl = (
    <input
      ref={ref}
      id={id}
      data-testid={testId}
      aria-invalid={hasError || undefined}
      aria-describedby={cx(ariaDescribedBy, errId) || undefined}
      className={cx('dk-input', mono && 'dk-input--mono', hasError && 'dk-input--error', className)}
      {...rest}
    />
  );

  if (!errorText) {
    return inputEl;
  }
  return (
    <div className="dk-field">
      {inputEl}
      <span id={errId} className="dk-field-error" role="alert">
        {errorText}
      </span>
    </div>
  );
});

export interface TextareaProps extends React.TextareaHTMLAttributes<HTMLTextAreaElement> {
  error?: boolean | string;
  mono?: boolean;
  testId?: string;
}

export const Textarea = React.forwardRef<HTMLTextAreaElement, TextareaProps>(function Textarea(
  { error, mono = false, className, testId, id, 'aria-describedby': ariaDescribedBy, ...rest },
  ref,
) {
  const autoErrId = useId();
  const hasError = Boolean(error);
  const errorText = typeof error === 'string' && error.length > 0 ? error : undefined;
  const errId = errorText ? `${id ?? autoErrId}-err` : undefined;
  const areaEl = (
    <textarea
      ref={ref}
      id={id}
      data-testid={testId}
      aria-invalid={hasError || undefined}
      aria-describedby={cx(ariaDescribedBy, errId) || undefined}
      className={cx(
        'dk-textarea',
        mono && 'dk-textarea--mono',
        hasError && 'dk-textarea--error',
        className,
      )}
      {...rest}
    />
  );

  if (!errorText) {
    return areaEl;
  }
  return (
    <div className="dk-field">
      {areaEl}
      <span id={errId} className="dk-field-error" role="alert">
        {errorText}
      </span>
    </div>
  );
});

export interface SelectProps extends React.SelectHTMLAttributes<HTMLSelectElement> {
  error?: boolean | string;
  mono?: boolean;
  testId?: string;
}

export const Select = React.forwardRef<HTMLSelectElement, SelectProps>(function Select(
  {
    error,
    mono = false,
    className,
    testId,
    id,
    'aria-describedby': ariaDescribedBy,
    children,
    ...rest
  },
  ref,
) {
  const autoErrId = useId();
  const hasError = Boolean(error);
  const errorText = typeof error === 'string' && error.length > 0 ? error : undefined;
  const errId = errorText ? `${id ?? autoErrId}-err` : undefined;
  const selectEl = (
    <select
      ref={ref}
      id={id}
      data-testid={testId}
      aria-invalid={hasError || undefined}
      aria-describedby={cx(ariaDescribedBy, errId) || undefined}
      className={cx('dk-select', mono && 'dk-select--mono', hasError && 'dk-select--error', className)}
      {...rest}
    >
      {children}
    </select>
  );

  if (!errorText) {
    return selectEl;
  }
  return (
    <div className="dk-field">
      {selectEl}
      <span id={errId} className="dk-field-error" role="alert">
        {errorText}
      </span>
    </div>
  );
});

/* ==========================================================================
   Segmented
   ========================================================================== */

export interface SegmentedOption<T extends string> {
  value: T;
  label: React.ReactNode;
  disabled?: boolean;
  testId?: string;
}

export interface SegmentedProps<T extends string> {
  options: ReadonlyArray<SegmentedOption<T>>;
  value: T;
  onChange: (value: T) => void;
  ariaLabel: string;
  size?: 'sm' | 'md';
  className?: string;
  testId?: string;
}

export function Segmented<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  size = 'sm',
  className,
  testId,
}: SegmentedProps<T>): React.ReactElement {
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const enabledIndices = options
      .map((opt, idx) => (opt.disabled ? -1 : idx))
      .filter((idx) => idx >= 0);
    if (enabledIndices.length === 0) return;

    const currentIdx = options.findIndex((opt) => opt.value === value);
    const pos = Math.max(0, enabledIndices.indexOf(currentIdx));
    let nextPos: number | null = null;

    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      nextPos = (pos + 1) % enabledIndices.length;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      nextPos = (pos - 1 + enabledIndices.length) % enabledIndices.length;
    } else if (event.key === 'Home') {
      nextPos = 0;
    } else if (event.key === 'End') {
      nextPos = enabledIndices.length - 1;
    }

    if (nextPos === null) return;
    event.preventDefault();
    const targetIdx = enabledIndices[nextPos];
    onChange(options[targetIdx].value);
    itemRefs.current[targetIdx]?.focus();
  };

  return (
    <div
      className={cx('dk-segmented', size === 'md' && 'dk-segmented--md', className)}
      role="radiogroup"
      aria-label={ariaLabel}
      data-testid={testId}
      onKeyDown={handleKeyDown}
    >
      {options.map((opt, idx) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            ref={(el) => {
              itemRefs.current[idx] = el;
            }}
            type="button"
            role="radio"
            aria-checked={active}
            tabIndex={active ? 0 : -1}
            disabled={opt.disabled}
            data-testid={opt.testId}
            className={cx('dk-segmented-item', active && 'dk-segmented-item--active')}
            onClick={() => {
              if (!opt.disabled && opt.value !== value) {
                onChange(opt.value);
              }
            }}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}

/* ==========================================================================
   Switch
   ========================================================================== */

export interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: React.ReactNode;
  description?: React.ReactNode;
  disabled?: boolean;
  id?: string;
  className?: string;
  testId?: string;
}

export function Switch({
  checked,
  onChange,
  label,
  description,
  disabled = false,
  id,
  className,
  testId,
}: SwitchProps): React.ReactElement {
  const autoId = useId();
  const baseId = id ?? autoId;
  const labelId = `${baseId}-label`;
  const descId = description ? `${baseId}-desc` : undefined;

  const toggle = () => {
    if (!disabled) {
      onChange(!checked);
    }
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === ' ' || event.key === 'Enter') {
      event.preventDefault();
      toggle();
    }
  };

  return (
    <button
      id={baseId}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-labelledby={labelId}
      aria-describedby={descId}
      disabled={disabled}
      data-testid={testId}
      className={cx('dk-switch', disabled && 'dk-switch--disabled', className)}
      onClick={toggle}
      onKeyDown={handleKeyDown}
    >
      <span className={cx('dk-switch-track', checked && 'dk-switch-track--on')} aria-hidden="true">
        <span className="dk-switch-thumb" />
      </span>
      <span className="dk-switch-copy">
        <span id={labelId} className="dk-switch-label">
          {label}
        </span>
        {description ? (
          <span id={descId} className="dk-switch-desc">
            {description}
          </span>
        ) : null}
      </span>
    </button>
  );
}

/* ==========================================================================
   Tabs
   ========================================================================== */

export interface TabItem<T extends string> {
  id: T;
  label: React.ReactNode;
  badge?: number | string;
  disabled?: boolean;
  testId?: string;
}

export interface TabsProps<T extends string> {
  items: ReadonlyArray<TabItem<T>>;
  value: T;
  onChange: (id: T) => void;
  ariaLabel?: string;
  className?: string;
  testId?: string;
}

export function Tabs<T extends string>({
  items,
  value,
  onChange,
  ariaLabel = 'Tabs',
  className,
  testId,
}: TabsProps<T>): React.ReactElement {
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const enabledIndices = items
      .map((item, idx) => (item.disabled ? -1 : idx))
      .filter((idx) => idx >= 0);
    if (enabledIndices.length === 0) return;

    const currentIdx = items.findIndex((item) => item.id === value);
    const pos = Math.max(0, enabledIndices.indexOf(currentIdx));
    let nextPos: number | null = null;

    if (event.key === 'ArrowRight') {
      nextPos = (pos + 1) % enabledIndices.length;
    } else if (event.key === 'ArrowLeft') {
      nextPos = (pos - 1 + enabledIndices.length) % enabledIndices.length;
    } else if (event.key === 'Home') {
      nextPos = 0;
    } else if (event.key === 'End') {
      nextPos = enabledIndices.length - 1;
    }

    if (nextPos === null) return;
    event.preventDefault();
    const targetIdx = enabledIndices[nextPos];
    onChange(items[targetIdx].id);
    tabRefs.current[targetIdx]?.focus();
  };

  return (
    <div
      className={cx('dk-tabs', className)}
      role="tablist"
      aria-label={ariaLabel}
      data-testid={testId}
      onKeyDown={handleKeyDown}
    >
      {items.map((item, idx) => {
        const active = item.id === value;
        return (
          <button
            key={item.id}
            ref={(el) => {
              tabRefs.current[idx] = el;
            }}
            type="button"
            role="tab"
            aria-selected={active}
            tabIndex={active ? 0 : -1}
            disabled={item.disabled}
            data-testid={item.testId}
            className={cx('dk-tab', active && 'dk-tab--active')}
            onClick={() => {
              if (!item.disabled && item.id !== value) {
                onChange(item.id);
              }
            }}
          >
            <span>{item.label}</span>
            {item.badge !== undefined && item.badge !== null ? (
              <span className="dk-tab-count">{item.badge}</span>
            ) : null}
          </button>
        );
      })}
    </div>
  );
}

/* ==========================================================================
   SectionLabel
   ========================================================================== */

export interface SectionLabelProps {
  label: string;
  count?: number | string;
  action?: React.ReactNode;
  className?: string;
  testId?: string;
}

export function SectionLabel({
  label,
  count,
  action,
  className,
  testId,
}: SectionLabelProps): React.ReactElement {
  return (
    <div className={cx('dk-section-label', className)} data-testid={testId}>
      <span className="dk-section-label-text">
        {count !== undefined && count !== null ? `${label} · ${count}` : label}
      </span>
      {action ? <span className="dk-section-label-action">{action}</span> : null}
    </div>
  );
}

/* ==========================================================================
   Row
   ========================================================================== */

export interface RowProps {
  lead?: React.ReactNode;
  title: React.ReactNode;
  meta?: React.ReactNode;
  trailing?: React.ReactNode;
  selected?: boolean;
  active?: boolean;
  disabled?: boolean;
  onClick?: (event: React.MouseEvent<HTMLElement> | React.KeyboardEvent<HTMLElement>) => void;
  ariaLabel?: string;
  role?: string;
  className?: string;
  testId?: string;
}

export function Row({
  lead,
  title,
  meta,
  trailing,
  selected = false,
  active = false,
  disabled = false,
  onClick,
  ariaLabel,
  role,
  className,
  testId,
}: RowProps): React.ReactElement {
  const interactive = Boolean(onClick);
  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!interactive || disabled || !onClick) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onClick(event);
    }
  };

  return (
    <div
      className={cx(
        'dk-row',
        interactive && 'dk-row--interactive',
        selected && 'dk-row--selected',
        active && 'dk-row--active',
        disabled && 'dk-row--disabled',
        className,
      )}
      role={role ?? (interactive ? 'button' : undefined)}
      tabIndex={interactive && !disabled ? 0 : undefined}
      aria-label={ariaLabel}
      aria-disabled={disabled || undefined}
      aria-current={active || undefined}
      data-testid={testId}
      onClick={disabled ? undefined : onClick}
      onKeyDown={handleKeyDown}
    >
      {lead ? <span className="dk-row-lead">{lead}</span> : null}
      <span className="dk-row-main">
        <span className="dk-row-title">{title}</span>
        {meta ? <span className="dk-row-meta">{meta}</span> : null}
      </span>
      {trailing ? <span className="dk-row-trailing">{trailing}</span> : null}
    </div>
  );
}

/* ==========================================================================
   Card
   ========================================================================== */

export interface CardProps {
  header?: React.ReactNode;
  footer?: React.ReactNode;
  padded?: boolean;
  className?: string;
  testId?: string;
  children: React.ReactNode;
}

export function Card({
  header,
  footer,
  padded = true,
  className,
  testId,
  children,
}: CardProps): React.ReactElement {
  return (
    <div className={cx('dk-card', className)} data-testid={testId}>
      {header ? <div className="dk-card-header">{header}</div> : null}
      <div className={cx('dk-card-body', !padded && 'dk-card-body--flush')}>{children}</div>
      {footer ? <div className="dk-card-footer">{footer}</div> : null}
    </div>
  );
}

/* ==========================================================================
   Table
   ========================================================================== */

export interface TableProps extends React.TableHTMLAttributes<HTMLTableElement> {
  wrapperClassName?: string;
  testId?: string;
}

export function Table({
  className,
  wrapperClassName,
  testId,
  children,
  ...rest
}: TableProps): React.ReactElement {
  return (
    <div className={cx('dk-table-wrap', wrapperClassName)}>
      <table className={cx('dk-table', className)} data-testid={testId} {...rest}>
        {children}
      </table>
    </div>
  );
}

export interface TableHeadProps extends React.HTMLAttributes<HTMLTableSectionElement> {}

export function TableHead({ children, ...rest }: TableHeadProps): React.ReactElement {
  return <thead {...rest}>{children}</thead>;
}

export interface TableBodyProps extends React.HTMLAttributes<HTMLTableSectionElement> {}

export function TableBody({ children, ...rest }: TableBodyProps): React.ReactElement {
  return <tbody {...rest}>{children}</tbody>;
}

export interface TableRowProps extends React.HTMLAttributes<HTMLTableRowElement> {
  selected?: boolean;
  interactive?: boolean;
}

export function TableRow({
  selected = false,
  interactive = false,
  className,
  tabIndex,
  onClick,
  onKeyDown,
  children,
  ...rest
}: TableRowProps): React.ReactElement {
  const isInteractive = interactive || Boolean(onClick);
  const handleKeyDown = (event: React.KeyboardEvent<HTMLTableRowElement>) => {
    onKeyDown?.(event);
    if (event.defaultPrevented || !isInteractive || !onClick) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onClick(event as unknown as React.MouseEvent<HTMLTableRowElement>);
    }
  };
  return (
    <tr
      className={cx(
        selected && 'dk-table-row--selected',
        isInteractive && 'dk-table-row--interactive',
        className,
      )}
      tabIndex={tabIndex ?? (isInteractive ? 0 : undefined)}
      onClick={onClick}
      onKeyDown={handleKeyDown}
      {...rest}
    >
      {children}
    </tr>
  );
}

export interface TableHeaderCellProps extends React.ThHTMLAttributes<HTMLTableCellElement> {
  numeric?: boolean;
  align?: 'left' | 'center' | 'right';
}

export function TableHeaderCell({
  numeric = false,
  align,
  className,
  children,
  ...rest
}: TableHeaderCellProps): React.ReactElement {
  return (
    <th
      className={cx(
        numeric && 'dk-table-cell--numeric',
        align === 'center' && 'dk-table-cell--center',
        align === 'right' && 'dk-table-cell--right',
        className,
      )}
      {...rest}
    >
      {children}
    </th>
  );
}

export interface TableCellProps extends React.TdHTMLAttributes<HTMLTableCellElement> {
  mono?: boolean;
  numeric?: boolean;
  align?: 'left' | 'center' | 'right';
}

export function TableCell({
  mono = false,
  numeric = false,
  align,
  className,
  children,
  ...rest
}: TableCellProps): React.ReactElement {
  return (
    <td
      className={cx(
        mono && 'dk-table-cell--mono',
        numeric && 'dk-table-cell--numeric',
        align === 'center' && 'dk-table-cell--center',
        align === 'right' && 'dk-table-cell--right',
        className,
      )}
      {...rest}
    >
      {children}
    </td>
  );
}

/* ==========================================================================
   EmptyState & ErrorState
   ========================================================================== */

export interface EmptyStateProps {
  title: React.ReactNode;
  description: React.ReactNode;
  action?: React.ReactNode;
  icon?: React.ReactNode;
  className?: string;
  testId?: string;
}

export function EmptyState({
  title,
  description,
  action,
  icon,
  className,
  testId,
}: EmptyStateProps): React.ReactElement {
  return (
    <div className={cx('dk-state', className)} data-testid={testId}>
      {icon ? (
        <span className="dk-state-icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <h2 className="dk-state-title">{title}</h2>
      <p className="dk-state-desc">{description}</p>
      {action ? <div className="dk-state-action">{action}</div> : null}
    </div>
  );
}

export interface ErrorStateProps {
  title?: React.ReactNode;
  message: React.ReactNode;
  hint?: React.ReactNode;
  onRetry?: () => void;
  retryLabel?: string;
  className?: string;
  testId?: string;
}

export function ErrorState({
  title = 'Could not load this view',
  message,
  hint,
  onRetry,
  retryLabel = 'Retry',
  className,
  testId,
}: ErrorStateProps): React.ReactElement {
  return (
    <div className={cx('dk-state', 'dk-state--error', className)} role="alert" data-testid={testId}>
      <h2 className="dk-state-title">{title}</h2>
      <p className="dk-state-desc">{message}</p>
      {hint ? <p className="dk-state-hint">{hint}</p> : null}
      {onRetry ? (
        <div className="dk-state-action">
          <Button variant="secondary" onClick={onRetry}>
            {retryLabel}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

/* ==========================================================================
   Skeleton
   ========================================================================== */

export interface SkeletonProps {
  variant?: 'block' | 'line' | 'rows';
  rows?: number;
  width?: string;
  height?: string;
  className?: string;
  testId?: string;
}

export function Skeleton({
  variant = 'line',
  rows = 4,
  width,
  height,
  className,
  testId,
}: SkeletonProps): React.ReactElement {
  if (variant === 'rows') {
    const count = Math.max(1, rows);
    return (
      <div
        className={cx('dk-skeleton-rows', className)}
        aria-busy="true"
        aria-live="polite"
        data-testid={testId}
      >
        {Array.from({ length: count }, (_, idx) => (
          <div key={idx} className="dk-skeleton-row" />
        ))}
      </div>
    );
  }

  return (
    <div
      className={cx(
        'dk-skeleton',
        variant === 'block' ? 'dk-skeleton--block' : 'dk-skeleton--line',
        className,
      )}
      style={width || height ? { width, height } : undefined}
      aria-busy="true"
      aria-live="polite"
      data-testid={testId}
    />
  );
}

/* ==========================================================================
   Popover
   ========================================================================== */

export interface PopoverProps {
  trigger: React.ReactNode;
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  align?: 'start' | 'end';
  side?: 'bottom' | 'top';
  ariaLabel?: string;
  className?: string;
  panelClassName?: string;
  testId?: string;
  children: React.ReactNode;
}

export function Popover({
  trigger,
  open: controlledOpen,
  defaultOpen = false,
  onOpenChange,
  align = 'start',
  side = 'bottom',
  ariaLabel,
  className,
  panelClassName,
  testId,
  children,
}: PopoverProps): React.ReactElement {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(defaultOpen);
  const isControlled = controlledOpen !== undefined;
  const open = isControlled ? controlledOpen : uncontrolledOpen;
  const rootRef = useRef<HTMLDivElement | null>(null);
  const onOpenChangeRef = useRef(onOpenChange);
  onOpenChangeRef.current = onOpenChange;

  const setOpen = (next: boolean) => {
    if (!isControlled) {
      setUncontrolledOpen(next);
    }
    onOpenChangeRef.current?.(next);
  };

  useEffect(() => {
    if (!open) return;

    const close = () => {
      if (!isControlled) {
        setUncontrolledOpen(false);
      }
      onOpenChangeRef.current?.(false);
    };

    const handlePointerDown = (event: MouseEvent) => {
      const target = event.target;
      if (target instanceof Node && rootRef.current && !rootRef.current.contains(target)) {
        close();
      }
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        close();
      }
    };

    document.addEventListener('mousedown', handlePointerDown);
    document.addEventListener('keydown', handleKeyDown);
    return () => {
      document.removeEventListener('mousedown', handlePointerDown);
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [open, isControlled]);

  return (
    <div ref={rootRef} className={cx('dk-popover-root', className)} data-testid={testId}>
      <span
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        aria-haspopup="true"
        className="dk-popover-trigger"
      >
        {trigger}
      </span>
      {open ? (
        <div
          className={cx(
            'dk-popover-panel',
            `dk-popover-panel--${side}`,
            `dk-popover-panel--${align}`,
            panelClassName,
          )}
          role="dialog"
          aria-label={ariaLabel}
        >
          {children}
        </div>
      ) : null}
    </div>
  );
}

/* ==========================================================================
   Menu
   ========================================================================== */

export interface MenuItem {
  id: string;
  label: React.ReactNode;
  onSelect: () => void;
  kbd?: string;
  danger?: boolean;
  disabled?: boolean;
  icon?: React.ReactNode;
  dividerBefore?: boolean;
  testId?: string;
}

export interface MenuProps {
  items: ReadonlyArray<MenuItem>;
  ariaLabel?: string;
  onClose?: () => void;
  className?: string;
  testId?: string;
}

export function Menu({
  items,
  ariaLabel = 'Menu',
  onClose,
  className,
  testId,
}: MenuProps): React.ReactElement {
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const enabledIndices = items
      .map((item, idx) => (item.disabled ? -1 : idx))
      .filter((idx) => idx >= 0);

    if (event.key === 'Escape') {
      if (onClose) {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
      return;
    }

    if (enabledIndices.length === 0) return;

    const activeEl = document.activeElement;
    const focusedIdx = itemRefs.current.findIndex((el) => el === activeEl);
    const pos = enabledIndices.indexOf(focusedIdx);

    if (event.key === 'ArrowDown') {
      event.preventDefault();
      const nextPos = pos < 0 ? 0 : (pos + 1) % enabledIndices.length;
      itemRefs.current[enabledIndices[nextPos]]?.focus();
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      const nextPos =
        pos < 0
          ? enabledIndices.length - 1
          : (pos - 1 + enabledIndices.length) % enabledIndices.length;
      itemRefs.current[enabledIndices[nextPos]]?.focus();
    } else if (event.key === 'Home') {
      event.preventDefault();
      itemRefs.current[enabledIndices[0]]?.focus();
    } else if (event.key === 'End') {
      event.preventDefault();
      itemRefs.current[enabledIndices[enabledIndices.length - 1]]?.focus();
    }
  };

  return (
    <div
      className={cx('dk-menu', className)}
      role="menu"
      aria-label={ariaLabel}
      data-testid={testId}
      onKeyDown={handleKeyDown}
    >
      {items.map((item, idx) => (
        <React.Fragment key={item.id}>
          {item.dividerBefore ? <div className="dk-menu-divider" role="separator" /> : null}
          <button
            ref={(el) => {
              itemRefs.current[idx] = el;
            }}
            type="button"
            role="menuitem"
            disabled={item.disabled}
            data-testid={item.testId}
            className={cx('dk-menu-item', item.danger && 'dk-menu-item--danger')}
            onClick={() => {
              if (item.disabled) return;
              item.onSelect();
            }}
          >
            <span className="dk-menu-item-main">
              {item.icon ? (
                <span className="dk-menu-item-icon" aria-hidden="true">
                  {item.icon}
                </span>
              ) : null}
              <span>{item.label}</span>
            </span>
            {item.kbd ? <Kbd>{item.kbd}</Kbd> : null}
          </button>
        </React.Fragment>
      ))}
    </div>
  );
}

/* ==========================================================================
   Modal
   ========================================================================== */

export interface ModalProps {
  open: boolean;
  onClose: () => void;
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  footer?: React.ReactNode;
  maxWidth?: string;
  closeLabel?: string;
  initialFocusRef?: React.RefObject<HTMLElement | null>;
  className?: string;
  testId?: string;
  children: React.ReactNode;
}

export function Modal({
  open,
  onClose,
  title,
  subtitle,
  footer,
  maxWidth,
  closeLabel = 'Close dialog',
  initialFocusRef,
  className,
  testId,
  children,
}: ModalProps): React.ReactElement | null {
  const titleId = useId();
  const subtitleId = useId();
  const dialogRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };

    document.addEventListener('keydown', handleKeyDown);
    const focusTarget = initialFocusRef?.current ?? dialogRef.current;
    focusTarget?.focus();

    return () => {
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [open, onClose, initialFocusRef]);

  if (!open) return null;

  return (
    <div
      className="dk-modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        ref={dialogRef}
        className={cx('dk-modal', className)}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={subtitle ? subtitleId : undefined}
        tabIndex={-1}
        style={maxWidth ? { maxWidth } : undefined}
        data-testid={testId}
      >
        <div className="dk-modal-header">
          <div className="dk-modal-heading">
            <h2 id={titleId} className="dk-modal-title">
              {title}
            </h2>
            {subtitle ? (
              <p id={subtitleId} className="dk-modal-subtitle">
                {subtitle}
              </p>
            ) : null}
          </div>
          <IconButton label={closeLabel} size="sm" onClick={onClose}>
            <span aria-hidden="true">×</span>
          </IconButton>
        </div>
        <div className="dk-modal-body">{children}</div>
        {footer ? <div className="dk-modal-footer">{footer}</div> : null}
      </div>
    </div>
  );
}
