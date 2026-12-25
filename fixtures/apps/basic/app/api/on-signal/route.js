// Apps close their database connections and send their last telemetry in such a handler. ?clean= waits
// so many milliseconds and then exits with 3; ?clean=now exits at once with 0.
export function POST(request) {
  const clean = new URL(request.url).searchParams.get('clean');
  for (const name of ['SIGTERM', 'SIGINT']) {
    process.on(name, async (...args) => {
      console.log(`the app saw ${args.join(' ')}`);
      if (clean === null) return;
      if (clean === 'now') process.exit(0);
      await new Promise((resolve) => setTimeout(resolve, Number(clean)));
      console.log('the app is clean');
      process.exit(3);
    });
  }
  return new Response('listening');
}
