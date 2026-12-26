import { after } from 'next/server';

export function POST() {
  after(async () => {
    console.log('work begins');
    await new Promise((resolve) => setTimeout(resolve, 1500));
    console.log(`work ends at ${Date.now()}`);
  });
  return new Response('soon');
}
