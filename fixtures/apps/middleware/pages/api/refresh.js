export default async function handler(req, res) {
  await res.revalidate(req.query.path);
  res.json({ done: true });
}
