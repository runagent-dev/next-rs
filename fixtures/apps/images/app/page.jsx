import Image from 'next/image';
import photo from './static/photo.png';

export default () => <main><Image src={photo} alt="static" /><Image src="/photo.jpg" alt="public" width={100} height={75} /></main>;
