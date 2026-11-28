

; Well-founded recursion: accessibility and the fixpoint over it. A
; definition by `[dec = m]` is `acc_fix F x (wf::measure_wf m x)`, and
; `acc_fix_eq` unfolds it one step.
(inductive (u) 2
  (Acc (pi ((α (Sort u) :i) (r (-> α α Prop))) (-> α Prop))
    (Acc.intro (pi ((α (Sort u) :i) (r (-> α α Prop) :i) (x α) (h (pi ((y α)) (-> (r y x) (Acc.{u} α r y)))))
      (Acc.{u} α r x)))))

(def acc_fix (u v)
  (pi ((α (Sort u) :i) (r (-> α α Prop) :i) (C (-> α (Sort v)) :i)
       (F (pi ((x α) (f (pi ((y α) (h (r y x))) (C y)))) (C x))) (x α) (a (Acc.{u} α r x)))
    (C x))
  (fun ((α (Sort u)) (r (-> α α Prop)) (C (-> α (Sort v)))
        (F (pi ((x α) (f (pi ((y α) (h (r y x))) (C y)))) (C x))) (x α) (a (Acc.{u} α r x)))
    (Acc.rec.{v,u} α r (fun ((y α) (_ (Acc.{u} α r y))) (C y))
      (fun ((y α) (h (pi ((z α)) (-> (r z y) (Acc.{u} α r z)))) (ih (pi ((z α) (hz (r z y))) (C z)))) (F y ih))
      x a)))

(theorem Acc.inv (u)
  (pi ((α (Sort u) :i) (r (-> α α Prop) :i) (x α :i) (y α :i) (a (Acc.{u} α r x)) (h (r y x))) (Acc.{u} α r y))
  (fun ((α (Sort u)) (r (-> α α Prop)) (x α) (y α) (a (Acc.{u} α r x)) (h (r y x)))
    ((Acc.rec.{0,u} α r (fun ((z α) (_ (Acc.{u} α r z))) (pi ((w α)) (-> (r w z) (Acc.{u} α r w))))
       (fun ((z α) (hz (pi ((w α)) (-> (r w z) (Acc.{u} α r w))))
             (ih (pi ((w α) (hw (r w z))) (pi ((v α)) (-> (r v w) (Acc.{u} α r v))))))
         hz)
       x a)
     y h)))

(theorem acc_fix_eq (u v)
  (pi ((α (Sort u) :i) (r (-> α α Prop) :i) (C (-> α (Sort v)) :i)
       (F (pi ((x α) (f (pi ((y α) (h (r y x))) (C y)))) (C x))) (x α) (a (Acc.{u} α r x)))
    (Eq.{v} (C x) (acc_fix.{u,v} α r C F x a)
      (F x (fun ((y α) (h (r y x))) (acc_fix.{u,v} α r C F y (Acc.inv.{u} α r x y a h))))))
  (fun ((α (Sort u)) (r (-> α α Prop)) (C (-> α (Sort v)))
        (F (pi ((x α) (f (pi ((y α) (h (r y x))) (C y)))) (C x))) (x α) (a (Acc.{u} α r x)))
    (Acc.rec.{0,u} α r
      (fun ((z α) (b (Acc.{u} α r z)))
        (Eq.{v} (C z) (acc_fix.{u,v} α r C F z b)
          (F z (fun ((y α) (h (r y z))) (acc_fix.{u,v} α r C F y (Acc.inv.{u} α r z y b h))))))
      (fun ((z α) (hz (pi ((w α)) (-> (r w z) (Acc.{u} α r w))))
            (ih (pi ((w α) (hw (r w z)))
                  (Eq.{v} (C w) (acc_fix.{u,v} α r C F w (hz w hw))
                    (F w (fun ((y α) (h (r y w))) (acc_fix.{u,v} α r C F y (Acc.inv.{u} α r w y (hz w hw) h))))))))
        (Eq.refl.{v} (C z) (F z (fun ((y α) (h (r y z))) (acc_fix.{u,v} α r C F y (hz y h))))))
      x a)))
