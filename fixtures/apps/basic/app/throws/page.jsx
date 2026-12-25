import { connection } from 'next/server';

export default async function Throws() {
  await connection();
  throw new Error('thrown by an app page');
}
