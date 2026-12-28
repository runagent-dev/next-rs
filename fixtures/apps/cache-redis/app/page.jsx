import { posts } from './posts';

// Static, with a value that has a tag.
export default async () => <p>{`page=${Date.now()} posts=${await posts()};`}</p>;
