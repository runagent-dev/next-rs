export default (req, res) => {
  for (let i = 0; i < 150; i++) res.setHeader(`x-${i}`, '1');
  res.end('ok');
};
