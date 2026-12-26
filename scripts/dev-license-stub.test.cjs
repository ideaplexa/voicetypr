'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { startDevLicenseStub } = require('./dev-license-stub.cjs');

test('dev license stub binds loopback and answers license validate and trial status', async () => {
  const stub = await startDevLicenseStub();
  try {
    assert.match(stub.baseUrl, /^http:\/\/127\.0\.0\.1:\d+\/api\/v1$/);

    const validateRes = await fetch(`${stub.baseUrl}/license/validate`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ licenseKey: 'TEST-KEY', deviceHash: 'abc123' }),
    });
    assert.equal(validateRes.status, 200);
    assert.deepEqual(await validateRes.json(), {
      success: true,
      data: { valid: true },
      message: null,
    });

    for (const path of ['/trial/status', '/trial/check']) {
      const trialRes = await fetch(`${stub.baseUrl}${path}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ deviceHash: 'abc123' }),
      });
      assert.equal(trialRes.status, 200);
      const trialBody = await trialRes.json();
      assert.equal(trialBody.success, true);
      assert.equal(trialBody.data.started, true);
      assert.equal(trialBody.data.isExpired, false);
      assert.equal(trialBody.data.daysLeft, 7);
      assert.ok(Date.parse(trialBody.data.expiresAt) > Date.now());
    }
  } finally {
    await stub.close();
  }
});

test('dev license stub rejects GET, mutating license/trial routes, and oversized bodies', async () => {
  const stub = await startDevLicenseStub();
  try {
    const getRes = await fetch(`${stub.baseUrl}/license/validate`);
    assert.equal(getRes.status, 405);

    for (const path of ['/license/activate', '/license/deactivate', '/trial/start', '/unknown']) {
      const res = await fetch(`${stub.baseUrl}${path}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: '{}',
      });
      assert.equal(res.status, 404, `expected 404 for ${path}`);
    }

    const hugeRes = await fetch(`${stub.baseUrl}/license/validate`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: 'x'.repeat(70 * 1024),
    });
    assert.equal(hugeRes.status, 413);
  } finally {
    await stub.close();
  }
});
