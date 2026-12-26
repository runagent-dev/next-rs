export default function handler(req, res) {
  res.setHeader('set-cookie', ['page=1', 'session=from-page']);
  res.json({ cookies: req.cookies });
}
