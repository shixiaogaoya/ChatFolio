import { Fragment, type ReactNode } from "react";
import { cn } from "@/lib/utils";

export interface SafeMarkdownViewProps {
  content: string;
  className?: string;
}

function isSafeHttpUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.toString();
    }
    return null;
  } catch {
    return null;
  }
}

function renderInlineNodes(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let rest = text;
  let seq = 0;

  while (rest.length > 0) {
    const nextCode = rest.indexOf("`");
    const nextBold = rest.indexOf("**");
    const nextStrike = rest.indexOf("~~");
    const nextLink = rest.indexOf("[");
    const nextItalic = findSingleStarIndex(rest);

    const candidates = [
      { kind: "code" as const, pos: nextCode },
      { kind: "bold" as const, pos: nextBold },
      { kind: "strike" as const, pos: nextStrike },
      { kind: "link" as const, pos: nextLink },
      { kind: "italic" as const, pos: nextItalic },
    ].filter((c) => c.pos >= 0);

    if (candidates.length === 0) {
      nodes.push(<Fragment key={`${keyPrefix}-t-${seq++}`}>{rest}</Fragment>);
      break;
    }

    candidates.sort((a, b) => a.pos - b.pos);
    const earliest = candidates[0];

    if (earliest.pos > 0) {
      nodes.push(
        <Fragment key={`${keyPrefix}-t-${seq++}`}>
          {rest.slice(0, earliest.pos)}
        </Fragment>,
      );
      rest = rest.slice(earliest.pos);
    }

    if (earliest.kind === "code") {
      const end = rest.indexOf("`", 1);
      if (end > 1) {
        const codeText = rest.slice(1, end);
        nodes.push(
          <code
            key={`${keyPrefix}-c-${seq++}`}
            className="rounded border border-border/60 bg-muted/70 px-1.5 py-0.5 font-mono text-[0.85em] text-foreground"
          >
            {codeText}
          </code>,
        );
        rest = rest.slice(end + 1);
        continue;
      }
    } else if (earliest.kind === "bold") {
      const end = rest.indexOf("**", 2);
      if (end > 2) {
        const inner = rest.slice(2, end);
        nodes.push(
          <strong key={`${keyPrefix}-b-${seq++}`} className="font-semibold text-foreground">
            {renderInlineNodes(inner, `${keyPrefix}-b-${seq}`)}
          </strong>,
        );
        rest = rest.slice(end + 2);
        continue;
      }
    } else if (earliest.kind === "strike") {
      const end = rest.indexOf("~~", 2);
      if (end > 2) {
        const inner = rest.slice(2, end);
        nodes.push(
          <del key={`${keyPrefix}-s-${seq++}`} className="text-muted-foreground line-through">
            {renderInlineNodes(inner, `${keyPrefix}-s-${seq}`)}
          </del>,
        );
        rest = rest.slice(end + 2);
        continue;
      }
    } else if (earliest.kind === "italic") {
      const end = findClosingSingleStar(rest, 1);
      if (end > 1) {
        const inner = rest.slice(1, end);
        nodes.push(
          <em key={`${keyPrefix}-i-${seq++}`} className="italic">
            {renderInlineNodes(inner, `${keyPrefix}-i-${seq}`)}
          </em>,
        );
        rest = rest.slice(end + 1);
        continue;
      }
    } else if (earliest.kind === "link") {
      const closeBracket = rest.indexOf("]", 1);
      if (closeBracket > 0 && rest[closeBracket + 1] === "(") {
        const closeParen = rest.indexOf(")", closeBracket + 2);
        if (closeParen > closeBracket + 2) {
          const label = rest.slice(1, closeBracket);
          const rawUrl = rest.slice(closeBracket + 2, closeParen);
          const safeHref = isSafeHttpUrl(rawUrl);
          if (safeHref) {
            nodes.push(
              <a
                key={`${keyPrefix}-a-${seq++}`}
                href={safeHref}
                target="_blank"
                rel="noopener noreferrer"
                className="font-medium text-primary underline underline-offset-4 hover:opacity-80"
              >
                {renderInlineNodes(label, `${keyPrefix}-a-${seq}`)}
              </a>,
            );
          } else {
            nodes.push(
              <Fragment key={`${keyPrefix}-a-${seq++}`}>{label}</Fragment>,
            );
          }
          rest = rest.slice(closeParen + 1);
          continue;
        }
      }
    }

    nodes.push(<Fragment key={`${keyPrefix}-ch-${seq++}`}>{rest[0]}</Fragment>);
    rest = rest.slice(1);
  }

  return nodes;
}

function findSingleStarIndex(text: string): number {
  for (let i = 0; i < text.length; i += 1) {
    if (text[i] === "*" && text[i + 1] !== "*" && (i === 0 || text[i - 1] !== "*")) {
      return i;
    }
  }
  return -1;
}

function findClosingSingleStar(text: string, from: number): number {
  for (let i = from; i < text.length; i += 1) {
    if (text[i] === "*" && text[i + 1] !== "*" && text[i - 1] !== "*") {
      return i;
    }
  }
  return -1;
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

function isTableSeparatorLine(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("|") || !trimmed.includes("-")) {
    return false;
  }
  const cells = splitTableRow(trimmed);
  return cells.length > 0 && cells.every((c) => /^:?-{3,}:?$/.test(c));
}

function isHorizontalRule(line: string): boolean {
  const t = line.trim();
  return /^(-{3,}|\*{3,}|_{3,})$/.test(t);
}

function matchHeading(line: string): { level: number; text: string } | null {
  const m = /^(#{1,4})\s+(.+?)\s*#*\s*$/.exec(line);
  if (!m) {
    return null;
  }
  return { level: m[1].length, text: m[2] };
}

function matchUnorderedItem(line: string): { indent: number; text: string } | null {
  const m = /^(\s*)[-*+]\s+(.*)$/.exec(line);
  if (!m) {
    return null;
  }
  return { indent: m[1].length, text: m[2] };
}

function matchOrderedItem(line: string): { indent: number; text: string } | null {
  const m = /^(\s*)\d+[.)]\s+(.*)$/.exec(line);
  if (!m) {
    return null;
  }
  return { indent: m[1].length, text: m[2] };
}

export function SafeMarkdownView({ content, className }: SafeMarkdownViewProps) {
  const lines = content.replace(/\r\n?/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // 1. 围栏代码块
    if (trimmed.startsWith("```")) {
      const lang = trimmed.slice(3).trim();
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trim().startsWith("```")) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) {
        i += 1;
      }
      blocks.push(
        <div
          key={`code-${i}`}
          className="overflow-hidden rounded-lg border border-border/70 bg-muted/50"
        >
          {lang && (
            <div className="border-b border-border/60 bg-muted/70 px-3 py-1 font-mono text-[10px] uppercase tracking-wide text-muted-foreground">
              {lang}
            </div>
          )}
          <pre className="overflow-x-auto p-3 font-mono text-xs leading-relaxed text-foreground">
            <code>{codeLines.join("\n")}</code>
          </pre>
        </div>,
      );
      continue;
    }

    // 2. 分割线
    if (isHorizontalRule(line)) {
      blocks.push(<hr key={`hr-${i}`} className="my-2 border-border/70" />);
      i += 1;
      continue;
    }

    // 3. 标题（H1~H4）
    const heading = matchHeading(trimmed);
    if (heading) {
      const key = `h-${i}`;
      const children = renderInlineNodes(heading.text, key);
      if (heading.level === 1) {
        blocks.push(
          <h1
            key={key}
            className="border-b border-border/60 pb-1.5 pt-1 text-lg font-bold tracking-tight text-foreground"
          >
            {children}
          </h1>,
        );
      } else if (heading.level === 2) {
        blocks.push(
          <h2
            key={key}
            className="border-b border-border/50 pb-1 pt-2 text-base font-semibold tracking-tight text-foreground"
          >
            {children}
          </h2>,
        );
      } else if (heading.level === 3) {
        blocks.push(
          <h3 key={key} className="pt-1.5 text-sm font-semibold text-foreground">
            {children}
          </h3>,
        );
      } else {
        blocks.push(
          <h4 key={key} className="pt-1 text-xs font-semibold text-foreground">
            {children}
          </h4>,
        );
      }
      i += 1;
      continue;
    }

    // 4. GFM 表格
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparatorLine(lines[i + 1])
    ) {
      const headerCells = splitTableRow(line);
      const startRowIdx = i;
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length && lines[i].trim().includes("|")) {
        bodyRows.push(splitTableRow(lines[i]));
        i += 1;
      }
      blocks.push(
        <div
          key={`tbl-${startRowIdx}`}
          className="overflow-x-auto rounded-lg border border-border/70"
        >
          <table className="w-full border-collapse text-left text-xs">
            <thead className="bg-muted/60">
              <tr>
                {headerCells.map((cell, cIdx) => (
                  <th
                    key={`th-${cIdx}`}
                    className="border-b border-border/70 px-3 py-2 font-semibold text-foreground"
                  >
                    {renderInlineNodes(cell, `th-${startRowIdx}-${cIdx}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-border/50">
              {bodyRows.map((row, rIdx) => (
                <tr key={`tr-${rIdx}`} className="hover:bg-accent/25">
                  {headerCells.map((_, cIdx) => (
                    <td key={`td-${cIdx}`} className="px-3 py-2 text-foreground/90">
                      {renderInlineNodes(
                        row[cIdx] ?? "",
                        `td-${startRowIdx}-${rIdx}-${cIdx}`,
                      )}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // 5. 引用块
    if (trimmed.startsWith(">")) {
      const startIdx = i;
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith(">")) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ""));
        i += 1;
      }
      blocks.push(
        <blockquote
          key={`q-${startIdx}`}
          className="space-y-1 rounded-r-md border-l-2 border-primary/60 bg-muted/35 px-3 py-2 text-xs leading-relaxed text-muted-foreground"
        >
          {quoteLines.map((ql, idx) => (
            <p key={`ql-${idx}`}>{renderInlineNodes(ql, `q-${startIdx}-${idx}`)}</p>
          ))}
        </blockquote>,
      );
      continue;
    }

    // 6. 无序列表
    if (matchUnorderedItem(line)) {
      const startIdx = i;
      const items: { indent: number; text: string }[] = [];
      while (i < lines.length) {
        const parsed = matchUnorderedItem(lines[i]);
        if (!parsed) {
          break;
        }
        items.push(parsed);
        i += 1;
      }
      blocks.push(
        <ul
          key={`ul-${startIdx}`}
          className="list-disc space-y-1.5 pl-5 text-sm leading-relaxed text-foreground/95"
        >
          {items.map((item, idx) => (
            <li
              key={`li-${idx}`}
              className={item.indent >= 2 ? "ml-4 list-[circle]" : undefined}
            >
              {renderInlineNodes(item.text, `ul-${startIdx}-${idx}`)}
            </li>
          ))}
        </ul>,
      );
      continue;
    }

    // 7. 有序列表
    if (matchOrderedItem(line)) {
      const startIdx = i;
      const items: { indent: number; text: string }[] = [];
      while (i < lines.length) {
        const parsed = matchOrderedItem(lines[i]);
        if (!parsed) {
          break;
        }
        items.push(parsed);
        i += 1;
      }
      blocks.push(
        <ol
          key={`ol-${startIdx}`}
          className="list-decimal space-y-1.5 pl-5 text-sm leading-relaxed text-foreground/95"
        >
          {items.map((item, idx) => (
            <li key={`oli-${idx}`}>
              {renderInlineNodes(item.text, `ol-${startIdx}-${idx}`)}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    // 8. 普通段落（遇到空行或特殊块级标记停止）
    const startIdx = i;
    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i];
      const curTrim = cur.trim();
      if (
        !curTrim ||
        curTrim.startsWith("```") ||
        curTrim.startsWith(">") ||
        isHorizontalRule(cur) ||
        Boolean(matchHeading(curTrim)) ||
        Boolean(matchUnorderedItem(cur)) ||
        Boolean(matchOrderedItem(cur)) ||
        (curTrim.includes("|") &&
          i + 1 < lines.length &&
          isTableSeparatorLine(lines[i + 1]))
      ) {
        break;
      }
      paraLines.push(curTrim);
      i += 1;
    }
    blocks.push(
      <p key={`p-${startIdx}`} className="text-sm leading-relaxed text-foreground/95">
        {paraLines.map((pl, idx) => (
          <Fragment key={`pl-${idx}`}>
            {idx > 0 && <br />}
            {renderInlineNodes(pl, `p-${startIdx}-${idx}`)}
          </Fragment>
        ))}
      </p>,
    );
  }

  return <div className={cn("space-y-3", className)}>{blocks}</div>;
}
