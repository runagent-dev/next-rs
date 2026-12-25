import { revalidatePath } from 'next/cache';
import { cookies } from 'next/headers';
import { redirect } from 'next/navigation';

async function save(form) {
  'use server';
  (await cookies()).set('user', String(form.get('name')));
  revalidatePath('/time');
  redirect('/dash');
}

export default function Actions() {
  return (
    <form action={save}>
      <input name="name" />
      <button>Save</button>
    </form>
  );
}
