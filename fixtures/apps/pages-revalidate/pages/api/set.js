import { state } from '../../lib/state';

export default (req, res) => {
  state.mode = req.query.mode;
  res.end('ok');
};
