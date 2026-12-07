# Phone as a microphone (throwaway spike, VOIC-29)

Not product code. Proves: phone browser mic -> WebRTC (DTLS-SRTP, Opus) -> this Mac -> transcript.

- `phone.html` is the page the phone opens (the shipped one would live on voicetypr.com).
- `server.mjs` plays three parts: the signalling relay (`/relay/*`, sees only AES-GCM ciphertext),
  the static phone page (`/m`), and the desktop end (`/`, `/transcribe`, localhost only).
- `desk.html` is what the Tauri webview would run: shows the QR, answers the phone, taps the remote
  track at 16 kHz and posts the utterance to `transcribe.py` (openai-whisper base.en stands in for Voicetypr's engines).
- `selftest.mjs` runs both ends in headless Chrome on one Mac with a WAV file as the fake microphone.

## Try it with a real phone (two minutes)

1. `./run.sh` (needs Node, python3 with openai-whisper; first run downloads base.en, 140 MB).
2. Open http://localhost:8788/ in Chrome on the Mac, click Start pairing, scan the QR code with the phone camera.
3. Allow the microphone on the phone, hold the round button, say a sentence, let go.
   The text appears on the Mac page and under the button on the phone.
4. Try: phone on mobile data instead of Wi-Fi; lock the phone while connected and unlock; switch apps.
   The Mac page logs what the phone reports (track muted, page hidden) and the network path.
5. `./run.sh --type` types the text into whichever app has focus (Terminal needs Accessibility).
6. Ctrl-C stops the server and the tunnel.
