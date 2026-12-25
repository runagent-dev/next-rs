import { stamp } from '../../lib/stamp';

// A timer revalidates it. Until then every server must send the version of the build.
export const revalidate = 3600;

export default async function Isr() {
  return <p>{`built at ${Date.now()}, stamp ${await stamp()}`}</p>;
}
