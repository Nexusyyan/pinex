import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & {
  size?: number;
};

function BaseIcon({ size = 16, children, ...props }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...props}
    >
      {children}
    </svg>
  );
}

/* Official Pinex monochrome brand mark: offset floating glass panes + sculpted pin stud */
export function BrandLogo({ size = 16, ...props }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      {...props}
    >
      <path
        d="M13.4 19.8H6.4Q4.2 19.8 4.2 17.6V10.6Q4.2 8.6 6.2 8.6H8.4"
        stroke="currentColor"
        strokeWidth={2}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <rect
        x="8.6"
        y="4.2"
        width="11.2"
        height="11.2"
        rx="2.6"
        stroke="currentColor"
        strokeWidth={2}
      />
      <circle cx="14.2" cy="9.8" r="2.2" fill="currentColor" />
    </svg>
  );
}

export function SlidersIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M3.5 5.5h13" />
      <path d="M3.5 10h13" />
      <path d="M3.5 14.5h13" />
      <circle cx="7" cy="5.5" r="1.75" fill="var(--ui-bg-canvas)" />
      <circle cx="13" cy="10" r="1.75" fill="var(--ui-bg-canvas)" />
      <circle cx="8.5" cy="14.5" r="1.75" fill="var(--ui-bg-canvas)" />
    </BaseIcon>
  );
}

export function KeyboardIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <rect x="2.5" y="5" width="15" height="10" rx="2" />
      <path d="M5.5 8.5h1M8.5 8.5h1M11.5 8.5h1M14.5 8.5h0.5" />
      <path d="M6.5 12h7" />
    </BaseIcon>
  );
}

export function CropPinIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M6 3v10a1 1 0 0 0 1 1h10" />
      <path d="M3 6h10a1 1 0 0 1 1 1v10" />
    </BaseIcon>
  );
}

export function FolderShareIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M2.75 6A1.5 1.5 0 0 1 4.25 4.5h3.5l1.5 1.75h6.5a1.5 1.5 0 0 1 1.5 1.5v6.75a1.5 1.5 0 0 1-1.5 1.5h-11.5a1.5 1.5 0 0 1-1.5-1.5V6z" />
    </BaseIcon>
  );
}

export function ScanTextIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M3.5 6.5V5a1.5 1.5 0 0 1 1.5-1.5h1.5" />
      <path d="M13.5 3.5H15A1.5 1.5 0 0 1 16.5 5v1.5" />
      <path d="M16.5 13.5V15a1.5 1.5 0 0 1-1.5 1.5h-1.5" />
      <path d="M6.5 16.5H5A1.5 1.5 0 0 1 3.5 15v-1.5" />
      <path d="M6.5 8h7M6.5 10.5h7M6.5 13h4.5" />
    </BaseIcon>
  );
}

export function VideoRecordIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <rect x="2.75" y="5.25" width="10.5" height="9.5" rx="1.75" />
      <path d="M13.25 8.75 17.25 6.5v7l-4-2.25" />
    </BaseIcon>
  );
}

export function ActivityMemoryIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M2.5 10.5h3l2-5.5 3 10 2.25-6 1.5 1.5h3.25" />
    </BaseIcon>
  );
}

export function PinIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M7.5 4h5l-1 4.5 2.5 2.25v1.25h-8v-1.25L8.5 8.5 7.5 4z" />
      <path d="M10 12v4.5" />
    </BaseIcon>
  );
}

export function SunIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <circle cx="10" cy="10" r="3.25" />
      <path d="M10 2.75v1.5M10 15.75v1.5M2.75 10h1.5M15.75 10h1.5M4.9 4.9l1.05 1.05M14.05 14.05l1.05 1.05M15.1 4.9l-1.05 1.05M5.95 14.05l-1.05 1.05" />
    </BaseIcon>
  );
}

export function MoonIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M15.75 11.75A6 6 0 0 1 8.25 4.25a6 6 0 1 0 7.5 7.5z" />
    </BaseIcon>
  );
}

export function GlobeIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <circle cx="10" cy="10" r="6.75" />
      <path d="M3.5 10h13" />
      <path d="M10 3.25c1.8 1.9 2.75 4.2 2.75 6.75S11.8 14.85 10 16.75C8.2 14.85 7.25 12.55 7.25 10S8.2 5.15 10 3.25z" />
    </BaseIcon>
  );
}

export function RefreshIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M16.25 9.5A6.25 6.25 0 1 1 14.5 5.2" />
      <path d="M16.25 3.5v2.75H13.5" />
    </BaseIcon>
  );
}

export function ShieldIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M10 2.75 16 5.25v4.5c0 3.7-2.55 6.45-6 7.5-3.45-1.05-6-3.8-6-7.5v-4.5L10 2.75z" />
    </BaseIcon>
  );
}

export function InfoIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <circle cx="10" cy="10" r="7" />
      <path d="M10 9v4.5" />
      <circle cx="10" cy="6.5" r="0.75" fill="currentColor" stroke="none" />
    </BaseIcon>
  );
}

export function AlertIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M10 3.25 17 15.75H3L10 3.25z" />
      <path d="M10 8v3.5" />
      <circle cx="10" cy="13.75" r="0.75" fill="currentColor" stroke="none" />
    </BaseIcon>
  );
}

export function TrashIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M4 5.5h12" />
      <path d="M8 5.5V4a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v1.5" />
      <path d="M5.5 5.5 6.25 16a1.25 1.25 0 0 0 1.25 1.25h5a1.25 1.25 0 0 0 1.25-1.25L14.5 5.5" />
    </BaseIcon>
  );
}

export function CopyIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <rect x="7" y="7" width="9.5" height="9.5" rx="1.5" />
      <path d="M13 7V5a1.5 1.5 0 0 0-1.5-1.5H5A1.5 1.5 0 0 0 3.5 5v6.5A1.5 1.5 0 0 0 5 13h2" />
    </BaseIcon>
  );
}

export function CheckIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M4.5 10.5 8.25 14.25 15.75 6.25" />
    </BaseIcon>
  );
}

export function ArrowRightIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M4.25 10h11.5" />
      <path d="M11.5 6 15.75 10l-4.25 4" />
    </BaseIcon>
  );
}

export function RepeatIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M14.5 4.25 17 6.75l-2.5 2.5" />
      <path d="M3.5 10V8.25A1.5 1.5 0 0 1 5 6.75h12" />
      <path d="M5.5 15.75 3 13.25l2.5-2.5" />
      <path d="M16.5 10v1.75a1.5 1.5 0 0 1-1.5 1.5H3" />
    </BaseIcon>
  );
}

export function ClickThroughIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M4.5 4.5 10 15.5l1.75-4 4-1.75L4.5 4.5z" />
      <path d="M12.5 12.5 16 16" />
    </BaseIcon>
  );
}

export function ScrollCaptureIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <rect x="4.5" y="3" width="11" height="14" rx="2" />
      <path d="M10 6.5v7" />
      <path d="M7.75 11.25 10 13.5l2.25-2.25" />
    </BaseIcon>
  );
}

export function FileImageIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M5.25 3.25h6.25l3.25 3.25v10.25a1 1 0 0 1-1 1h-8.5a1 1 0 0 1-1-1V4.25a1 1 0 0 1 1-1z" />
      <path d="M11.25 3.5V6.75h3.25" />
      <path d="M6.75 14l2.25-2.5 1.75 1.75 1.25-1.25 1.5 2" />
    </BaseIcon>
  );
}

export function ExternalLinkIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M11.5 4.25h4.25V8.5" />
      <path d="M9.5 10.5 15.5 4.5" />
      <path d="M14.5 11.25v3a1.5 1.5 0 0 1-1.5 1.5H5.75a1.5 1.5 0 0 1-1.5-1.5V7a1.5 1.5 0 0 1 1.5-1.5h3" />
    </BaseIcon>
  );
}

export function PowerIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M10 3.25v6" />
      <path d="M6.25 5.65a5.75 5.75 0 1 0 7.5 0" />
    </BaseIcon>
  );
}

export function DownloadUpdateIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M10 3.5v8.25" />
      <path d="M6.75 8.75 10 12l3.25-3.25" />
      <path d="M4 14.25v1a1.5 1.5 0 0 0 1.5 1.5h9a1.5 1.5 0 0 0 1.5-1.5v-1" />
    </BaseIcon>
  );
}

export function EyeIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M2.5 10s2.85-4.75 7.5-4.75S17.5 10 17.5 10s-2.85 4.75-7.5 4.75S2.5 10 2.5 10z" />
      <circle cx="10" cy="10" r="2.25" />
    </BaseIcon>
  );
}

export function SaveAsIcon(props: IconProps) {
  return (
    <BaseIcon {...props}>
      <path d="M3 5.75A1.5 1.5 0 0 1 4.5 4.25h3.25l1.5 1.75h6.25A1.5 1.5 0 0 1 17 7.5v7A1.5 1.5 0 0 1 15.5 16h-11A1.5 1.5 0 0 1 3 14.5v-8.75z" />
      <path d="M10 8.5v4.5" />
      <path d="M7.75 10.75 10 13l2.25-2.25" />
    </BaseIcon>
  );
}

export function MinimizeGlyph() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
      <path d="M1 5h8" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

export function MaximizeGlyph() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
      <rect x="1.5" y="1.5" width="7" height="7" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

export function CloseGlyph() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
      <path d="M1.5 1.5 8.5 8.5M8.5 1.5 1.5 8.5" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}
