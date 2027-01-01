const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

export const REPORT_EMAIL_MAX_LENGTH = 254;

/** What's wrong with a report's reply address, or "" when we can reply to it. */
export function reportEmailError(email: string): string {
  if (!email) return "Please enter your email address so we can reply.";
  return EMAIL_PATTERN.test(email) ? "" : "Please enter a valid email address.";
}
