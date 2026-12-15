import { appendFileSync, readdirSync, statSync } from 'node:fs';
import { basename, join } from 'node:path';

const directory = process.argv[2];
if (!directory) throw new Error('Usage: node installer-size.mjs <installer-directory>');
const installers = readdirSync(directory).filter((name) => /\.(dmg|exe)$/.test(name));
if (installers.length !== 1) throw new Error('Expected exactly one installer');
const installer = join(directory, installers[0]);
const bytes = statSync(installer).size;
const text = `\n### Installer size\n- ${basename(installer)}: ${bytes} bytes.\n- No same-commit installer without the sidecar was built; added installer bytes cannot be isolated from this measurement.\n`;
console.log(text);
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, text);
