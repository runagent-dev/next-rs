import { state } from '../../lib/state';

export const getStaticPaths = () => ({ paths: ['1', '2', '3', '4'].map((id) => ({ params: { id } })), fallback: false });
export const getStaticProps = () => {
  if (state.mode === 'throw') throw new Error('the CMS is down');
  if (state.mode === 'gone') return { notFound: true };
  return { props: { at: Date.now() } };
};
export default ({ at }) => <p>{`t=${at};`}</p>;
