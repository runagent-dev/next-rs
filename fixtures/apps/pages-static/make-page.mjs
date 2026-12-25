// Stands for the work that real apps do before `next build`, such as `prisma generate`.
import { writeFileSync } from 'node:fs';
writeFileSync('pages/made.jsx', 'export default () => <p>made by the build script</p>;\n');
