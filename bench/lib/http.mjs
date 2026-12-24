// The little of HTTP/1.1 that the load generator needs.

/** The length of the first complete response in `buffer`, or undefined when some of it is missing. */
export function answerEnd(buffer) {
  const headEnd = buffer.indexOf('\r\n\r\n');
  if (headEnd < 0) return undefined;
  const head = buffer.latin1Slice(0, headEnd).toLowerCase();
  const start = headEnd + 4;
  const length = /\r\ncontent-length: *(\d+)/.exec(head);
  if (length) return buffer.length >= start + Number(length[1]) ? start + Number(length[1]) : undefined;
  if (!/\r\ntransfer-encoding: *chunked/.test(head)) return start;
  let at = start;
  for (;;) {
    const line = buffer.indexOf('\r\n', at);
    if (line < 0) return undefined;
    const size = parseInt(buffer.latin1Slice(at, line), 16);
    at = line + 2 + size + 2;
    if (at > buffer.length) return undefined;
    if (size === 0) return at;
  }
}
