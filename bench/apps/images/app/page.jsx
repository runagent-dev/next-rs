import Image from 'next/image';

export default () => <div>{Array.from({ length: 24 }, (_, i) => <Image key={i} src={`/${i % 4}.png`} width={128} height={128} alt={`Picture ${i}`} />)}</div>;
