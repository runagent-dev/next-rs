// Apps close their database connections and send their last telemetry in such a handler.
export function POST() {
  process.on('SIGTERM', () => console.log('the app saw SIGTERM'));
  return new Response('listening');
}
