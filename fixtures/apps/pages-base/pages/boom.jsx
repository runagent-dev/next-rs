export function getServerSideProps() {
  throw new Error('thrown by getServerSideProps');
}

export default () => <p>never</p>;
