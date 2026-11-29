import { useId, type SVGProps } from "react";

export type BrandLogoProps = SVGProps<SVGSVGElement> & {
  size?: number;
  variant?: "mono" | "tile";
};

/* Official Pinex brand component:
 * - "mono": currentColor offset glass panes + pin stud (for compact chrome/headers)
 * - "tile": Light Ceramic Tile + obsidian floating glass pane + 45deg emerald pushpin
 */
export function BrandLogo({
  size = 20,
  variant = "mono",
  ...props
}: BrandLogoProps) {
  const uid = useId().replace(/:/g, "");

  if (variant === "tile") {
    const bgId = `pinex-bl-bg-${uid}`;
    const glowId = `pinex-bl-glow-${uid}`;
    const paneId = `pinex-bl-pane-${uid}`;
    const tackId = `pinex-bl-tack-${uid}`;

    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 1024 1024"
        fill="none"
        aria-hidden="true"
        {...props}
      >
        <defs>
          <linearGradient
            id={bgId}
            x1="512"
            y1="96"
            x2="512"
            y2="928"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#ffffff" />
            <stop offset="100%" stopColor="#f1f7f4" />
          </linearGradient>
          <radialGradient
            id={glowId}
            cx="690"
            cy="250"
            r="520"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#10b981" stopOpacity="0.14" />
            <stop offset="100%" stopColor="#10b981" stopOpacity="0" />
          </radialGradient>
          <linearGradient
            id={paneId}
            x1="584"
            y1="248"
            x2="584"
            y2="672"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#1e293b" />
            <stop offset="100%" stopColor="#0f172a" />
          </linearGradient>
          <linearGradient
            id={tackId}
            x1="0"
            y1="-110"
            x2="0"
            y2="128"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#34d399" />
            <stop offset="55%" stopColor="#10b981" />
            <stop offset="100%" stopColor="#059669" />
          </linearGradient>
        </defs>
        <rect x="64" y="64" width="896" height="896" rx="200" fill={`url(#${bgId})`} />
        <rect x="64" y="64" width="896" height="896" rx="200" fill={`url(#${glowId})`} />
        <rect
          x="67"
          y="67"
          width="890"
          height="890"
          rx="197"
          stroke="#cbd5e1"
          strokeOpacity="0.85"
          strokeWidth="8"
        />
        <rect
          x="212"
          y="366"
          width="412"
          height="412"
          rx="78"
          fill="#e2e8f0"
          fillOpacity="0.78"
          stroke="#94a3b8"
          strokeOpacity="0.58"
          strokeWidth="18"
        />
        <rect
          x="364"
          y="272"
          width="432"
          height="432"
          rx="86"
          fill="#000000"
          opacity="0.18"
        />
        <rect
          x="364"
          y="246"
          width="432"
          height="432"
          rx="86"
          fill={`url(#${paneId})`}
        />
        <g transform="translate(580 462) rotate(45)">
          <path d="M -18 40 H 18 L 4 122 Q 0 132 -4 122 Z" fill="#059669" />
          <rect x="-74" y="-108" width="148" height="42" rx="21" fill={`url(#${tackId})`} />
          <path d="M -42 -68 H 42 L 62 12 H -62 Z" fill={`url(#${tackId})`} />
          <rect x="-86" y="4" width="172" height="38" rx="19" fill={`url(#${tackId})`} />
        </g>
      </svg>
    );
  }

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
