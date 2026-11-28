; List functions and lemmas: the ghost model of `vec` and `seq`.
(namespace lst)

(fun len (T) ((xs (lst T))) nat
  (when xs
    (is nil 0)
    (is (cons _ tail) (+ (len tail) 1))))

(fun cat (T) ((xs (lst T)) (ys (lst T))) (lst T)
  (when xs
    (is nil ys)
    (is (cons h t) (cons h (cat t ys)))))

(fun map (T U) ((f (-> T U)) (xs (lst T))) (lst U)
  (when xs
    (is nil nil)
    (is (cons h t) (cons (f h) (map f t)))))

(fun rev (T) ((xs (lst T))) (lst T)
  (when xs
    (is nil nil)
    (is (cons h t) (cat (rev t) (seq h)))))

(fun sum () ((xs (lst nat))) nat
  (when xs
    (is nil 0)
    (is (cons h t) (+ h (sum t)))))

(thm nil_cat (T) ((xs (lst T))) (== (cat nil xs) xs) :smp rfl)

(thm cons_cat (T) ((x T) (xs (lst T)) (ys (lst T))) (== (cat (cons x xs) ys) (cons x (cat xs ys))) :smp rfl)

(thm cat_nil (T) ((xs (lst T))) (== (cat xs nil) xs) :smp
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf cat) (rew ih))))

(thm cat_assoc (T) ((xs (lst T)) (ys (lst T)) (zs (lst T)))
  (== (cat (cat xs ys) zs) (cat xs (cat ys zs)))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf cat) (rew ih))))

(thm len_nil (T) () (== (len (@ nil T)) 0) :smp rfl)

(thm len_cons (T) ((x T) (xs (lst T))) (== (len (cons x xs)) (+ (len xs) 1)) :smp rfl)

(thm len_cat (T) ((xs (lst T)) (ys (lst T))) (== (len (cat xs ys)) (+ (len xs) (len ys)))
  (ind xs
    (is nil (unf cat len) (rew nat::zero_add))
    (is (cons h t ih) (unf cat len) (rew ih nat::add_right_comm))))

(thm map_nil (T U) ((f (-> T U))) (== (map f nil) nil) :smp rfl)

(thm map_cons (T U) ((f (-> T U)) (x T) (xs (lst T))) (== (map f (cons x xs)) (cons (f x) (map f xs))) :smp rfl)

(thm map_cat (T U) ((f (-> T U)) (xs (lst T)) (ys (lst T)))
  (== (map f (cat xs ys)) (cat (map f xs) (map f ys)))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf cat map) (rew ih))))

(thm len_map (T U) ((f (-> T U)) (xs (lst T))) (== (len (map f xs)) (len xs))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf map len) (rew ih))))

(thm rev_cat (T) ((xs (lst T)) (ys (lst T))) (== (rev (cat xs ys)) (cat (rev ys) (rev xs)))
  (ind xs
    (is nil (unf cat rev) (rew cat_nil))
    (is (cons h t ih) (unf cat rev) (rew ih cat_assoc))))

(thm rev_rev (T) ((xs (lst T))) (== (rev (rev xs)) xs)
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf rev) (rew rev_cat ih))))
