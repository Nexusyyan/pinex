import { useId, type SVGProps } from "react";

export type BrandLogoProps = SVGProps<SVGSVGElement> & {
  size?: number;
  variant?: "mono" | "tile";
};

const SQUIRCLE_TILE_PATH =
  "M 512 64 L 718 64 C 868 64 960 156 960 306 L 960 718 C 960 868 868 960 718 960 L 306 960 C 156 960 64 868 64 718 L 64 306 C 64 156 156 64 306 64 Z";

/* Official Pinex brand component (Aperture Viewfinder P2):
 * - "mono": currentColor open viewfinder corners + focus jewel (for compact chrome)
 * - "tile": Ceramic-White G2 squircle + mint-cyan-azure viewfinder corners + emerald focus jewel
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
    const vfId = `pinex-bl-vf-${uid}`;
    const jewelId = `pinex-bl-jewel-${uid}`;

    return (
      <svg
        width={size}
        height={size}
        viewBox="56 56 912 912"
        fill="none"
        aria-hidden="true"
        {...props}
      >
        <defs>
          <linearGradient
            id={bgId}
            x1="120"
            y1="100"
            x2="900"
            y2="924"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#ffffff" />
            <stop offset="72%" stopColor="#feffff" />
            <stop offset="100%" stopColor="#f0f9ff" />
          </linearGradient>
          <radialGradient
            id={glowId}
            cx="680"
            cy="280"
            r="520"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#38bdf8" stopOpacity="0.11" />
            <stop offset="100%" stopColor="#38bdf8" stopOpacity="0" />
          </radialGradient>
          <linearGradient
            id={vfId}
            x1="250"
            y1="250"
            x2="774"
            y2="774"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#2dd4bf" />
            <stop offset="48%" stopColor="#0ea5e9" />
            <stop offset="100%" stopColor="#2563eb" />
          </linearGradient>
          <linearGradient
            id={jewelId}
            x1="418"
            y1="418"
            x2="606"
            y2="606"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#34d399" />
            <stop offset="100%" stopColor="#06b6d4" />
          </linearGradient>
        </defs>
        <path d={SQUIRCLE_TILE_PATH} fill={`url(#${bgId})`} />
        <path d={SQUIRCLE_TILE_PATH} fill={`url(#${glowId})`} />
        <path
          d={SQUIRCLE_TILE_PATH}
          fill="none"
          stroke="#cbd5e1"
          strokeOpacity="0.78"
          strokeWidth="12"
        />
        <g
          stroke={`url(#${vfId})`}
          strokeWidth="92"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          <path d="M 260 402 V 316 Q 260 260 316 260 H 402" />
          <path d="M 622 260 H 708 Q 764 260 764 316 V 402" />
          <path d="M 764 622 V 708 Q 764 764 708 764 H 622" />
          <path d="M 402 764 H 316 Q 260 764 260 708 V 622" />
        </g>
        <circle cx="512" cy="512" r="108" fill={`url(#${jewelId})`} />
        <circle cx="484" cy="482" r="28" fill="#ffffff" opacity="0.38" />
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
      <g
        stroke="currentColor"
        strokeWidth={2.35}
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M 3.9 8.9 V 5.9 Q 3.9 3.9 5.9 3.9 H 8.9" />
        <path d="M 15.1 3.9 H 18.1 Q 20.1 3.9 20.1 5.9 V 8.9" />
        <path d="M 20.1 15.1 V 18.1 Q 20.1 20.1 18.1 20.1 H 15.1" />
        <path d="M 8.9 20.1 H 5.9 Q 3.9 20.1 3.9 18.1 V 15.1" />
      </g>
      <circle cx="12" cy="12" r="3.2" fill="currentColor" />
    </svg>
  );
}
