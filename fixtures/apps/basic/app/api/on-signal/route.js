// Apps close their database connections and send their last telemetry in such a handler. ?clean= waits
// so many milliseconds and then exits with 3; ?clean=now exits at once with 0. ?lines= writes
// so many lines. ?ask= asks the app itself for a path before the exit, until it no longer gets 200.
export function POST(request) {
  const { searchParams } = new URL(request.url);
  const clean = searchParams.get('clean');
  for (const name of ['SIGTERM', 'SIGINT']) {
    process.on(name, async (...args) => {
      console.log(`the app saw ${args.join(' ')}`);
      for (let i = 0; i < Number(searchParams.get('lines')); i++) console.log(`last line ${i} ${'x'.repeat(40)}`);
      if (clean === null) return;
      if (clean === 'now') process.exit(0);
      await new Promise((resolve) => setTimeout(resolve, Number(clean)));
      const ask = searchParams.get('ask');
      for (let status = 200; ask && status === 200; ) {
        ({ status } = await fetch(`http://localhost:${process.env.PORT}${ask}`));
        if (status !== 200) console.log(`the app got ${status}`);
        else await new Promise((resolve) => setTimeout(resolve, 100));
      }
      console.log('the app is clean');
      process.exit(3);
    });
  }
  return new Response('listening');
}
