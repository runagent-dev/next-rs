import { connection } from 'next/server';
import { stamp } from '../../lib/stamp';

// Renders on each request, with a value that the build cached.
export default async function Cached() {
  await connection();
  return <p>{`stamp ${await stamp()}`}</p>;
}
