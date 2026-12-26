#!/usr/bin/env node
'use strict';

const http = require('node:http');

const MAX_BODY_BYTES = 64 * 1024;
const TRIAL_DAYS = 7;

function sendJson(res, status, payload) {
  const body = Buffer.from(JSON.stringify(payload), 'utf8');
  res.writeHead(status, {
    'content-type': 'application/json',
    'content-length': String(body.length),
  });
  res.end(body);
}

function drainBody(req, limitBytes, onDone) {
  let bytes = 0;
  let exceeded = false;
  req.on('data', (chunk) => {
    bytes += chunk.length;
    if (bytes > limitBytes && !exceeded) {
      exceeded = true;
      req.resume();
    }
  });
  req.on('end', () => onDone(exceeded));
}

function handleRequest(req, res) {
  if (req.method !== 'POST') {
    res.writeHead(405, { allow: 'POST' });
    res.end();
    return;
  }

  const pathname = new URL(req.url || '/', 'http://127.0.0.1').pathname;

  drainBody(req, MAX_BODY_BYTES, (exceeded) => {
    if (exceeded) {
      sendJson(res, 413, { success: false, error: 'payload_too_large', message: 'Payload too large' });
      return;
    }

    if (pathname === '/api/v1/license/validate') {
      sendJson(res, 200, {
        success: true,
        data: { valid: true },
        message: null,
      });
      return;
    }

    if (pathname === '/api/v1/trial/status' || pathname === '/api/v1/trial/check') {
      const expiresAt = new Date(Date.now() + TRIAL_DAYS * 24 * 60 * 60 * 1000).toISOString();
      sendJson(res, 200, {
        success: true,
        data: {
          started: true,
          isExpired: false,
          daysLeft: TRIAL_DAYS,
          expiresAt,
        },
      });
      return;
    }

    sendJson(res, 404, { success: false, error: 'not_found', message: 'Not found' });
  });
}

function startDevLicenseStub({ port = 0 } = {}) {
  return new Promise((resolve, reject) => {
    const server = http.createServer(handleRequest);
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => {
      server.removeListener('error', reject);
      const address = server.address();
      if (!address || typeof address === 'string') {
        server.close(() => reject(new Error('Failed to resolve loopback port')));
        return;
      }
      const baseUrl = `http://127.0.0.1:${address.port}/api/v1`;
      resolve({
        port: address.port,
        baseUrl,
        close: () =>
          new Promise((done) => {
            server.close(() => done());
            server.closeAllConnections?.();
          }),
      });
    });
  });
}

module.exports = { startDevLicenseStub };

if (require.main === module) {
  const portArgIndex = process.argv.indexOf('--port');
  const port = portArgIndex >= 0 ? Number(process.argv[portArgIndex + 1]) || 0 : 0;
  startDevLicenseStub({ port })
    .then((stub) => {
      process.stdout.write(`${stub.baseUrl}\n`);
      const shutdown = () => {
        stub.close().finally(() => process.exit(0));
      };
      process.on('SIGINT', shutdown);
      process.on('SIGTERM', shutdown);
    })
    .catch((err) => {
      process.stderr.write(`[dev-license-stub] ${err.message}\n`);
      process.exit(1);
    });
}
