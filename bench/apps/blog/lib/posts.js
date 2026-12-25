/** The posts, as a slow content system would give them. */
export const posts = Array.from({ length: 100 }, (_, id) => ({ id, title: `Post ${id}`, body: `Text of post ${id}. `.repeat(60) }));

export async function find(id) {
  await new Promise((resolve) => setTimeout(resolve, 5));
  return posts[Number(id)];
}
