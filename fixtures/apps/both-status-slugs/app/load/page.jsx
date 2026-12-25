// Works in the build, and fails to load on the server.
if (process.env.NEXT_PHASE !== 'phase-production-build') throw new Error('it does not load');

export const dynamic = 'force-dynamic';
export default () => <p>never</p>;
