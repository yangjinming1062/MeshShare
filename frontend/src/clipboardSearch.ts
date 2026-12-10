import type { ClipboardHistoryItem } from './types';

const SEPARATOR = /[\s·\-_/]/;

/** 单词按字符子序列匹配：连续命中权重最高，字符串开头次之，分隔符之后再次之。 */
function tokenScore(token: string, text: string): number | null {
  let score = 0;
  let last = -2;
  for (let matched = 0; matched < token.length; matched += 1) {
    const index = text.indexOf(token[matched], last + 1);
    if (index < 0) return null;
    score += 1;
    if (index === last + 1) score += 3;
    else if (index === 0) score += 2;
    else if (SEPARATOR.test(text[index - 1])) score += 1;
    last = index;
  }
  return score;
}

function scoreTokens(tokens: string[], haystack: string): number | null {
  let total = 0;
  for (const token of tokens) {
    const score = tokenScore(token, haystack);
    if (score === null) return null;
    total += score;
  }
  return total;
}

/** 搜索覆盖列表已有的文字预览、来源设备与内容类型，不读取完整正文。 */
function haystack(item: ClipboardHistoryItem): string {
  // 词内没有空白。保留原空白段仍有相同的邻接与分隔权重，只需去掉开头空白以保留前缀权重。
  return `${item.text_preview ?? ''} ${item.source_name}${item.has_image ? ' 图片' : ''}${item.has_text ? ' 文字' : ''}`
    .trimStart().toLowerCase();
}

export function filterClipboardHistory(items: ClipboardHistoryItem[], query: string): ClipboardHistoryItem[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return items;
  const tokens = normalized.split(/\s+/);
  const matches: Array<{ item: ClipboardHistoryItem; score: number }> = [];
  for (const item of items) {
    const score = scoreTokens(tokens, haystack(item));
    if (score !== null) matches.push({ item, score });
  }
  matches.sort((left, right) => right.score - left.score || right.item.updated_at_ms - left.item.updated_at_ms);
  return matches.map((match) => match.item);
}
