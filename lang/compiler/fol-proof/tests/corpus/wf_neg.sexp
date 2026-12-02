(namespace wfn)
(fun bad () ((n nat)) nat (if (== n 0) 0 (bad n)) (:dec n))
