import { useEffect, useId, useRef, type CSSProperties, type ReactNode } from "react";

interface ToggleSwitchProps {
  checked: boolean;
  onChange: (next: boolean) => void;
  ariaLabel: string;
  id?: string;
  disabled?: boolean;
}

export function ToggleSwitch({
  checked,
  onChange,
  ariaLabel,
  id,
  disabled = false,
}: ToggleSwitchProps) {
  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      disabled={disabled}
      className="winui-switch"
      onClick={() => onChange(!checked)}
    >
      <span className="winui-switch-track" aria-hidden="true">
        <span className="winui-switch-knob" />
      </span>
    </button>
  );
}

export interface SegmentedOption<T extends string | number> {
  value: T;
  label: string;
}

interface SegmentedControlProps<T extends string | number> {
  value: T;
  options: ReadonlyArray<SegmentedOption<T>>;
  onChange: (next: T) => void;
  ariaLabel: string;
}

export function SegmentedControl<T extends string | number>({
  value,
  options,
  onChange,
  ariaLabel,
}: SegmentedControlProps<T>) {
  return (
    <div className="segmented" role="radiogroup" aria-label={ariaLabel}>
      {options.map((opt) => {
        const selected = opt.value === value;
        return (
          <button
            key={String(opt.value)}
            type="button"
            role="radio"
            aria-checked={selected}
            className="segmented-btn"
            onClick={() => {
              if (!selected) {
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

interface FluentSliderProps {
  value: number;
  min: number;
  max: number;
  step?: number;
  valueText: string;
  ariaLabel: string;
  id?: string;
  onChange: (next: number) => void;
}

export function FluentSlider({
  value,
  min,
  max,
  step = 1,
  valueText,
  ariaLabel,
  id,
  onChange,
}: FluentSliderProps) {
  const autoId = useId();
  const inputId = id ?? autoId;
  const pct = max > min ? Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100)) : 0;
  const style = {
    "--slider-progress": `${pct}%`,
  } as CSSProperties;

  return (
    <div className="slider-wrap">
      <input
        id={inputId}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-label={ariaLabel}
        aria-valuetext={valueText}
        className="fluent-slider"
        style={style}
        onChange={(e) => onChange(Number(e.target.value))}
      />
      <span className="slider-value-pill tabular">{valueText}</span>
    </div>
  );
}

interface SettingRowProps {
  label: string;
  description?: string;
  icon?: ReactNode;
  control?: ReactNode;
  htmlFor?: string;
  vertical?: boolean;
  children?: ReactNode;
}

export function SettingRow({
  label,
  description,
  icon,
  control,
  htmlFor,
  vertical = false,
  children,
}: SettingRowProps) {
  return (
    <div className={`setting-row${vertical ? " vertical" : ""}`}>
      <div className="setting-row-lead">
        {icon ? (
          <span className="setting-row-icon" aria-hidden="true">
            {icon}
          </span>
        ) : null}
        <div className="setting-row-text">
          {htmlFor ? (
            <label htmlFor={htmlFor} className="setting-row-label">
              {label}
            </label>
          ) : (
            <div className="setting-row-label">{label}</div>
          )}
          {description ? <div className="setting-row-desc">{description}</div> : null}
        </div>
      </div>
      {control ? <div className="setting-row-control">{control}</div> : null}
      {children}
    </div>
  );
}

interface SpecStripProps {
  items: ReadonlyArray<string>;
}

export function SpecStrip({ items }: SpecStripProps) {
  return (
    <div className="spec-strip">
      {items.map((item) => (
        <span key={item} className="spec-chip mono tabular">
          {item}
        </span>
      ))}
    </div>
  );
}

interface PaneHeaderProps {
  title: string;
  description?: string;
  actions?: ReactNode;
  hideTitle?: boolean;
}

export function PaneHeader({
  title,
  description,
  actions,
  hideTitle = false,
}: PaneHeaderProps) {
  if (hideTitle) {
    if (!description && !actions) {
      return null;
    }
    return (
      <div className="pane-subbar">
        {description ? <p className="pane-subbar-desc">{description}</p> : <span />}
        {actions ? <div className="pane-header-actions">{actions}</div> : null}
      </div>
    );
  }

  return (
    <div className="pane-header">
      <div className="pane-header-text">
        <h1 id="main-content-heading" tabIndex={-1} className="pane-title">
          {title}
        </h1>
        {description ? <p className="pane-desc">{description}</p> : null}
      </div>
      {actions ? <div className="pane-header-actions">{actions}</div> : null}
    </div>
  );
}

interface StatusBadgeProps {
  tone: "ok" | "warn" | "danger" | "neutral";
  label: string;
}

export function StatusBadge({ tone, label }: StatusBadgeProps) {
  return (
    <span className={`status-badge ${tone}`}>
      <span className="status-dot" aria-hidden="true" />
      <span>{label}</span>
    </span>
  );
}

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  description: string;
  cancelLabel: string;
  confirmLabel: string;
  onCancel: () => void;
  onConfirm: () => void;
}

export function ConfirmDialog({
  open,
  title,
  description,
  cancelLabel,
  confirmLabel,
  onCancel,
  onConfirm,
}: ConfirmDialogProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const titleId = useId();

  useEffect(() => {
    const el = dialogRef.current;
    if (!el) {
      return;
    }
    if (open) {
      if (!el.open && typeof el.showModal === "function") {
        el.showModal();
      } else if (!el.open) {
        el.setAttribute("open", "true");
      }
    } else if (el.open) {
      if (typeof el.close === "function") {
        el.close();
      } else {
        el.removeAttribute("open");
      }
    }
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <dialog
      ref={dialogRef}
      className="fluent-dialog"
      aria-labelledby={titleId}
      onCancel={(e) => {
        e.preventDefault();
        onCancel();
      }}
    >
      <div className="fluent-dialog-body">
        <h2 id={titleId} className="fluent-dialog-title">
          {title}
        </h2>
        <p className="fluent-dialog-desc">{description}</p>
      </div>
      <div className="fluent-dialog-foot">
        <button type="button" className="btn" onClick={onCancel}>
          {cancelLabel}
        </button>
        <button type="button" className="btn btn-primary" onClick={onConfirm}>
          {confirmLabel}
        </button>
      </div>
    </dialog>
  );
}
