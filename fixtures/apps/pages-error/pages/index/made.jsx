export const getStaticProps = () => ({ props: { made: 'yes' } });

export default ({ made }) => <p>made {made}</p>;
