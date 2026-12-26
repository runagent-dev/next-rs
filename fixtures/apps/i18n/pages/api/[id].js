export default async (req, res) => {
  if (req.query.path) {
    try {
      await res.revalidate(req.query.path);
    } catch (error) {
      return res.status(500).json({ error: error.message });
    }
  }
  res.json({ url: req.url, query: req.query });
};
