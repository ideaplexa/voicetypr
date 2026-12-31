# Phone pairing and writing profiles

Start Network Sharing with a password, choose **Pair phone**, then open
**Pair Desktop** on the phone. Check the computer name and certificate
fingerprint before confirming. Choose **Hide** when finished.

The QR contains the sharing password. Anyone with that password and network
access can read and change the shared writing profile unless policy disables
sync. Changing the password revokes the old credential. The phone must verify
the pinned SHA-256 leaf certificate fingerprint before sending the password.
The QR lists current private, link-local and Tailscale IPv4 addresses. If an
interface came up after sharing started, restart sharing to bind it.

The URI is `voicetypr://pair?d=` followed by unpadded base64url UTF-8 JSON.
Version 1 uses `v`, `id`, `n`, `h`, `p`, `fp` and `k`. The current iOS and
Android parsers also need the identical `name`, `port` and `password` fields.
Never paste a real pairing URI into a bug report.

## TLS API

The same TLS listener, `X-Voicetypr-Key` authentication, rate limit and host
license checks apply to transcription and profile requests. Profile sync
always requires a nonempty configured password. An open server returns 403.
Missing or incorrect credentials on a protected server return 401.

- `GET /api/v1/sync/pull?since=0&limit=200` returns `records`, a string
  `cursor` and `has_more`. Start at zero, persist the cursor after applying
  each page, and continue while `has_more` is true. Keep a cursor per host.
- `POST /api/v1/sync/push` takes a JSON object with a `records` array and a
  Content-Length of at most 256 KiB. Invalid batches fail as a whole. A
  successful response includes `applied`, `ignored`, `rejected`, `cursor` and
  `server_records` (the winning records for the supplied keys). Advance the
  pull cursor only from pull responses.

The desktop exchanges core SyncRecord values for custom words, snippets,
replacement rules, app rules and supported writing preferences. Deletions
travel as tombstones. LAN and account sync maintain separate clocks and
cursors against the same desktop writing settings. Transcripts, credentials
and audio are excluded. As with all profile sync, content entered by the
user as a snippet or dictionary term is shared.

For `paste_at_cursor`, the desktop applies local writing rules and formatting
before insertion. The response retains raw recognizer text for the client.
Remote paste requires its own opt-in. It never requests AI Polish.
