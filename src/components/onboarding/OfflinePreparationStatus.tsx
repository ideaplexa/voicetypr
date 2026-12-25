/** The download error in words a user can act on, never the raw message. */
export function failureReason(error: string) {
  const text = error.toLowerCase();
  if (/no space left|not enough (free )?(disk )?space|insufficient (disk )?space|disk (is )?full/.test(text)) {
    return "There isn’t enough free disk space for it.";
  }
  if (/(checksum|hash|sha-?256) mismatch|corrupt/.test(text)) return "The file didn’t download correctly.";
  if (/timed out|timeout|connection (reset|refused|closed|aborted)|error sending request|failed to connect|could not connect|dns|network is unreachable|offline/.test(text)) {
    return "The connection dropped. Check your internet and try again.";
  }
  return "Try again.";
}
