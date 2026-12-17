import { useMemo } from "react";
import { parseReleaseNotes, type InlineSpan } from "../lib/releaseNotes";

interface ReleaseNotesContentProps {
  raw: string | null | undefined;
}

function renderSpans(spans: InlineSpan[]) {
  return spans.map((span, idx) => {
    if (span.kind === "strong") {
      return (
        <strong key={idx} className="pinex-rn-strong">
          {span.text}
        </strong>
      );
    }
    if (span.kind === "code") {
      return (
        <code key={idx} className="pinex-rn-code mono tabular">
          {span.text}
        </code>
      );
    }
    return <span key={idx}>{span.text}</span>;
  });
}

export function ReleaseNotesContent({ raw }: ReleaseNotesContentProps) {
  const parsed = useMemo(() => parseReleaseNotes(raw), [raw]);

  if (parsed.blocks.length === 0) {
    return null;
  }

  return (
    <div className="update-notes-body">
      {parsed.blocks.map((block, idx) => {
        if (block.kind === "heading") {
          return (
            <div key={idx} className="pinex-rn-heading">
              {block.text}
            </div>
          );
        }
        if (block.kind === "list") {
          return (
            <ul key={idx} className="pinex-rn-list">
              {block.items.map((item, itemIdx) => (
                <li key={itemIdx}>{renderSpans(item)}</li>
              ))}
            </ul>
          );
        }
        return (
          <p key={idx} className="pinex-rn-para">
            {renderSpans(block.spans)}
          </p>
        );
      })}
    </div>
  );
}
