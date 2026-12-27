import { createClient, RESP_TYPES } from 'redis';

/** `undefined` during the build, which has no Redis. */
export const client = process.env.REDIS_SOCKET
  ? await createClient({ socket: { path: process.env.REDIS_SOCKET } }).on('error', (error) => console.error(`redis: ${error.message}`)).connect()
  : undefined;
/** Gives buffers, not text. */
export const binary = client?.withTypeMapping({ [RESP_TYPES.BLOB_STRING]: Buffer });
