;;; gossip-blobs.el --- Everyone at once, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; `M-x gossip-everyone' shows everyone as a soft blob.  Whoever talks is
;; drawn together and bumps, and nobody else ever touches, so that a touch
;; can be relied on.  Draw a loop round some of them, or choose them with
;; SPC, and RET writes to them all at once.
;;
;; `gossip-transfers.el' is the other side of the page: files between devices.
;;
;; The first half only knows where things are and how they move; it is the
;; same as `gossipd/tui/src/blobs.rs': keep the two alike.  One unit is a
;; character across.
;;
;;; Code:

(require 'gossip)
(require 'cl-lib)

;; Not there in an Emacs without windows, which shows rows.
(declare-function font-info "font.c")
(declare-function image-flush "image.c")
;; Only called on the page of files, once that is loaded.
(declare-function gossip-transfers--write "gossip-transfers")
(declare-function gossip-transfers--last "gossip-transfers")
(declare-function gossip-transfers--fill "gossip-transfers")
(declare-function gossip-transfers--moves-p "gossip-transfers")
(declare-function gossip-transfers--svg-pieces "gossip-transfers")

;;; How they move

(defconst gossip-blob--points 40 "Distances from a blob's middle to its edge, all the way round.")
(defconst gossip-tank--talk 8.0 "How long two count as talking after a message between them.")
(defconst gossip-tank--calm 12.0 "Motion ends this long after its last cause, whatever happens.")
(defconst gossip-tank--step (/ 1.0 60))
(defconst gossip-tank--touch 0.9 "Between the edges of two who talk.")
(defconst gossip-tank--apart 2.4 "Between the edges of two who don't.")
(defconst gossip-tank--rim 1.6 "Between a group's outline and those in it.")

;; Outlines are counted in whole numbers, `gossip-blob--one' for one unit:
;; those leave no garbage, and there are thousands of them for a picture.
(eval-and-compile
  (defconst gossip-blob--one 65536))
(defconst gossip-blob--far (* 10000 gossip-blob--one))

(defsubst gossip-blob--whole (units)
  "UNITS as outlines count."
  (round (* gossip-blob--one units)))

(defconst gossip-blob--cos
  (vconcat (cl-loop for k below gossip-blob--points
                    collect (gossip-blob--whole (cos (/ (* 2 float-pi k) gossip-blob--points))))))
(defconst gossip-blob--sin
  (vconcat (cl-loop for k below gossip-blob--points
                    collect (gossip-blob--whole (sin (/ (* 2 float-pi k) gossip-blob--points))))))
(defconst gossip-blob--square
  (vconcat (cl-loop for k below gossip-blob--points for angle = (/ (* 2 float-pi k) gossip-blob--points)
                    collect (gossip-blob--whole
                             (* 0.98 (expt (+ (expt (abs (cos angle)) 3.4) (expt (abs (sin angle)) 3.4)) (/ -1 3.4))))))
  "The shape of an agent when nothing presses on it: squarish.")
(defconst gossip-blob--round (make-vector gossip-blob--points gossip-blob--one) "That of a person.")

(cl-defstruct (gossip-blob (:type vector) (:conc-name gossip-blob--) (:constructor gossip-blob--make)
                           (:copier nil))
  id agent x y
  (vx 0.0) (vy 0.0)
  ;; Its size, and when it is not slipping past others; since when it can't
  ;; get home, or (below zero) is slipping.
  size full (stuck 0.0)
  home-x home-y area
  ;; From its middle to its edge, how fast that moves, and what it can be at most.
  (ring nil) (swell (make-vector gossip-blob--points 0)) (limit (make-vector gossip-blob--points gossip-blob--far))
  ;; Where to look: at whom it talks to.
  (look-x 0.0) (look-y 0.0)
  ;; When a message last got here.
  (hit -9.0))

(cl-defstruct (gossip-area (:type vector) (:conc-name gossip-area--) (:constructor gossip-area--make)
                           (:copier copy-gossip-area))
  "Where those live who belong together: a group, or all others here or elsewhere."
  group here (x 0.0) (y 0.0) (w 0.0) (h 0.0) (n 0))

(cl-defstruct (gossip-tank (:conc-name gossip-tank--) (:constructor gossip-tank--make) (:copier nil))
  (blobs []) (w 0.0) (h 0.0) areas
  still                                 ; No motion: everyone is where they would end up.
  chosen (hold '(0.0 . 0.0))            ; Where the chosen gather.
  dirty                                 ; Without motion: somebody has to be put elsewhere.
  grab                                  ; One that hangs on the mouse: (ID X Y).
  talks                                 ; (FROM TO AT PLACE), the last one first.
  (time 0.0) (until 0.0) (quiet 0))

(defsubst gossip-tank--long (x y)
  "How long X, Y is, never quite nothing."
  (max 0.001 (sqrt (+ (* x x) (* y y)))))

(defun gossip-blob--shape (b)
  "What to multiply the size of B with all the way round."
  (if (gossip-blob--agent b) gossip-blob--square gossip-blob--round))

(defun gossip-blob--edge (b angle)
  "From the middle of B to its edge, ANGLE from the right, clockwise."
  (let* ((at (* gossip-blob--points (/ (mod angle (* 2 float-pi)) (* 2 float-pi))))
         (i (floor at)) (ring (gossip-blob--ring b))
         (from (aref ring (mod i gossip-blob--points))) (to (aref ring (mod (1+ i) gossip-blob--points))))
    (/ (+ from (* (- to from) (- at i))) gossip-blob--one)))

(defun gossip-blob--reach (b)
  "How far the edge of B is from its middle at most."
  (let ((ring (gossip-blob--ring b)) (most 0))
    (dotimes (k gossip-blob--points)
      (when (> (aref ring k) most) (setq most (aref ring k))))
    (/ (float most) gossip-blob--one)))

(defun gossip-blob--press (b nx ny dist)
  "Nothing of B beyond DIST in the direction NX, NY."
  (let ((limit (gossip-blob--limit b)) (nx (gossip-blob--whole nx)) (ny (gossip-blob--whole ny))
        (dist (* gossip-blob--one (gossip-blob--whole dist))))
    (dotimes (k gossip-blob--points)
      (let ((along (/ (+ (* (aref gossip-blob--cos k) nx) (* (aref gossip-blob--sin k) ny)) gossip-blob--one)))
        (when (> along (eval-when-compile (/ gossip-blob--one 20)))
          (let ((far (/ dist along)))
            (when (< far (aref limit k)) (aset limit k far))))))))

;; Places

(defun gossip-area--grid (a)
  "In how many columns the blobs of A are, and the room for each, as a cons."
  (let ((rim (if (gossip-area--group a) (* 2 gossip-tank--rim) 0.0)) (n (gossip-area--n a))
        (best (cons 1 0.0)))
    (cl-loop for cols from 1 to n
             for fits = (min (/ (- (gossip-area--w a) rim) cols)
                             (/ (- (gossip-area--h a) rim) (/ (+ n cols -1) cols)))
             when (>= fits (cdr best)) do (setq best (cons cols fits)))
    best))

(defun gossip-area--divide (whole all)
  "Give each of the areas ALL a share of WHOLE, in order."
  (if (null (cdr all))
      (dolist (a all)
        (setf (gossip-area--x a) (gossip-area--x whole) (gossip-area--y a) (gossip-area--y whole)
              (gossip-area--w a) (gossip-area--w whole) (gossip-area--h a) (gossip-area--h whole)))
    (let* ((total (apply #'+ (mapcar #'gossip-area--n all)))
           (first (lambda (at) (apply #'+ (mapcar #'gossip-area--n (seq-take all at)))))
           (at (car (seq-sort-by (lambda (at) (abs (- (* 2 (funcall first at)) total))) #'<
                                 (number-sequence 1 (1- (length all))))))
           (share (max 0.3 (min 0.7 (/ (float (funcall first at)) total))))
           (one (copy-gossip-area whole)) (two (copy-gossip-area whole)))
      (if (>= (gossip-area--w whole) (gossip-area--h whole))
          (let ((w (* share (gossip-area--w whole))))
            (setf (gossip-area--w one) w
                  (gossip-area--x two) (+ (gossip-area--x whole) w)
                  (gossip-area--w two) (- (gossip-area--w whole) w)))
        (let ((h (* share (gossip-area--h whole))))
          (setf (gossip-area--h one) h
                (gossip-area--y two) (+ (gossip-area--y whole) h)
                (gossip-area--h two) (- (gossip-area--h whole) h))))
      (gossip-area--divide one (seq-take all at))
      (gossip-area--divide two (seq-drop all at)))))

(defun gossip-tank--area-of (areas who)
  "The one of AREAS where WHO, as in `gossip-tank--set', lives."
  (pcase-let ((`(,_ ,_ ,here ,group) who))
    (seq-find (lambda (a) (and (equal (gossip-area--group a) group)
                               (eq (gossip-area--here a) (and here (not group) t))))
              areas)))

(defun gossip-tank--room (who w h)
  "How WHO fit in W by H: the areas, and how big each can be, as a cons."
  (let (areas)
    (dolist (p who)
      (if-let* ((a (gossip-tank--area-of areas p)))
          (cl-incf (gossip-area--n a))
        (push (gossip-area--make :group (nth 3 p) :here (and (nth 2 p) (not (nth 3 p)) t) :n 1) areas)))
    ;; This computer on the left, elsewhere on the right, groups between.
    (setq areas (seq-sort-by (lambda (a) (cond ((gossip-area--here a) "0")
                                               ((gossip-area--group a) (concat "1" (gossip-area--group a)))
                                               (t "2")))
                             #'string< areas))
    (gossip-area--divide (gossip-area--make :w w :h h) areas)
    ;; So that any two can also pass each other.
    (cons areas (min (/ (- (apply #'min 1e9 (mapcar (lambda (a) (cdr (gossip-area--grid a))) areas))
                           gossip-tank--apart 1.0)
                        2.3)
                     (/ (- h gossip-tank--apart 2.2) 4.1)))))

(defun gossip-tank--find (tank id)
  "The blob of TANK with ID."
  (seq-find (lambda (b) (equal (gossip-blob--id b) id)) (gossip-tank--blobs tank)))

(defun gossip-tank--index (tank id)
  "Which blob of TANK has ID."
  (cl-position id (gossip-tank--blobs tank) :key #'gossip-blob--id :test #'equal))

(defun gossip-tank--set (tank who w h now)
  "Let WHO, each (ID AGENT HERE GROUP), live in TANK, W by H, in this order."
  (unless (and (= w (gossip-tank--w tank)) (= h (gossip-tank--h tank))
               (= (length who) (length (gossip-tank--blobs tank)))
               (cl-every (lambda (b p)
                           (and (equal (gossip-blob--id b) (car p))
                                (equal (gossip-area--group (gossip-blob--area b)) (nth 3 p))))
                         (gossip-tank--blobs tank) who))
    ;; Another window size: everyone stays where they are in it.
    (when (and (> (gossip-tank--w tank) 0) (> (gossip-tank--h tank) 0))
      (let ((kx (/ w (gossip-tank--w tank))) (ky (/ h (gossip-tank--h tank))) (hold (gossip-tank--hold tank)))
        (seq-doseq (b (gossip-tank--blobs tank))
          (setf (gossip-blob--x b) (* kx (gossip-blob--x b)) (gossip-blob--y b) (* ky (gossip-blob--y b))))
        (setf (gossip-tank--hold tank) (cons (* kx (car hold)) (* ky (cdr hold))))))
    (pcase-let* ((`(,areas . ,size) (gossip-tank--room who w h))
                 (old tank) (met (make-hash-table :test #'eq)) (size (max 2.0 (min 7.4 size))) (blobs nil))
      (dolist (p who)
        (let* ((a (gossip-tank--area-of areas p))
               (cols (car (gossip-area--grid a))) (n (gossip-area--n a)) (rows (/ (+ n cols -1) cols))
               (i (gethash a met 0)) (col (mod i cols)) (row (/ i cols))
               ;; The last row may be shorter: spread it.
               (across (if (= (1+ row) rows) (- n (* row cols)) cols))
               (rim (if (gossip-area--group a) gossip-tank--rim 0.0))
               (cw (/ (- (gossip-area--w a) (* 2 rim)) across)) (ch (/ (- (gossip-area--h a) (* 2 rim)) rows))
               ;; Not in line like soldiers, if there is room.
               (shift (* (if (cl-evenp col) -1 1)
                         (max 0.0 (min (* ch 0.2) (- (/ ch 2) (* size 1.15) (/ gossip-tank--apart 2) 0.5)))))
               (x (+ (gossip-area--x a) rim (* cw (+ col 0.5))))
               (y (+ (gossip-area--y a) rim (* ch (+ row 0.5)) shift))
               (size (if (nth 1 p) size (* 0.94 size)))
               (b (or (gossip-tank--find old (car p)) (gossip-blob--make :id (car p) :agent (nth 1 p) :x x :y y))))
          (puthash a (1+ i) met)
          (setf (gossip-blob--home-x b) x (gossip-blob--home-y b) y (gossip-blob--area b) a
                (gossip-blob--size b) size (gossip-blob--full b) size (gossip-blob--stuck b) 0.0)
          (unless (gossip-blob--ring b)
            (setf (gossip-blob--ring b) (vconcat (mapcar (lambda (k) (round (* k size))) (gossip-blob--shape b)))))
          (push b blobs)))
      (setf (gossip-tank--blobs tank) (vconcat (nreverse blobs))
            (gossip-tank--areas tank) areas (gossip-tank--w tank) w (gossip-tank--h tank) h
            (gossip-tank--chosen tank) (seq-filter (lambda (id) (assoc id who)) (gossip-tank--chosen tank)))
      (unless (assoc (car (gossip-tank--grab tank)) who)
        (setf (gossip-tank--grab tank) nil)))
    (gossip-tank--wake tank now 0.0)))

;; What happens

(defun gossip-tank--wake (tank now lasts)
  "Let TANK move, for something at NOW that LASTS."
  (setf (gossip-tank--until tank) (max (gossip-tank--until tank) (+ now lasts gossip-tank--calm))
        (gossip-tank--quiet tank) 0
        (gossip-tank--dirty tank) t))

(defun gossip-tank--said (tank from to now &optional place)
  "Something was said FROM one TO another; PLACE is where the user wants that."
  (let ((a (gossip-tank--find tank from)) (b (gossip-tank--find tank to)))
    (when (and a b (not (eq a b)))
      (let ((again (seq-find (lambda (talk) (and (equal (car talk) from) (equal (cadr talk) to) (< (- now (nth 2 talk)) 0.25)))
                             (gossip-tank--talks tank))))
        (setf (gossip-tank--talks tank)
              (cons (list from to now place)
                    (seq-remove (lambda (talk) (or (and (member from talk) (member to talk))
                                                   (>= (- now (nth 2 talk)) gossip-tank--talk)))
                                (gossip-tank--talks tank))))
        (gossip-tank--wake tank now gossip-tank--talk)
        (unless again
          (let* ((dx (- (gossip-blob--x b) (gossip-blob--x a))) (dy (- (gossip-blob--y b) (gossip-blob--y a)))
                 (d (gossip-tank--long dx dy)))
            (cl-incf (gossip-blob--vx a) (* 62 (/ dx d)))
            (cl-incf (gossip-blob--vy a) (* 62 (/ dy d)))
            (setf (gossip-blob--hit b) now)))))))

(defun gossip-tank--with (tank id now)
  "Whom ID talks to in TANK, the last one first."
  (cl-loop for (from to at) in (gossip-tank--talks tank)
           when (< (- now at) gossip-tank--talk)
           if (equal from id) collect to else if (equal to id) collect from))

;; By hand

(defun gossip-tank--toggle (tank id now)
  "Choose ID, or let go of it."
  (when (gossip-tank--find tank id)
    (let ((chosen (gossip-tank--chosen tank)))
      (gossip-tank--choose tank (if (member id chosen) (remove id chosen) (append chosen (list id))) now))))

(defun gossip-tank--choose (tank ids now)
  "Choose IDS and nobody else; they gather halfway."
  (setf (gossip-tank--chosen tank) ids)
  (let ((all (seq-filter (lambda (b) (member (gossip-blob--id b) ids)) (gossip-tank--blobs tank))))
    (gossip-tank--pull tank
                       (/ (apply #'+ 0.0 (mapcar #'gossip-blob--x all)) (max 1 (length all)))
                       (/ (apply #'+ 0.0 (mapcar #'gossip-blob--y all)) (max 1 (length all)))
                       now)))

(defun gossip-tank--pull (tank x y now)
  "Gather the chosen at X, Y."
  (let* ((w (gossip-tank--w tank)) (h (gossip-tank--h tank)) (edge (min 6.0 (/ w 2) (/ h 2))))
    (setf (gossip-tank--hold tank) (cons (max edge (min x (- w edge))) (max edge (min y (- h edge)))))
    (gossip-tank--wake tank now 0.0)))

(defun gossip-tank--hang (tank on now)
  "Hang one on the mouse, ON being (ID X Y), or let go of it."
  (setf (gossip-tank--grab tank) on)
  (gossip-tank--wake tank now 0.0))

(defun gossip-tank--under (tank x y)
  "The blob of TANK at X, Y."
  (seq-find (lambda (b)
              (let ((dx (- x (gossip-blob--x b))) (dy (- y (gossip-blob--y b))))
                (<= (sqrt (+ (* dx dx) (* dy dy))) (max 1.5 (gossip-blob--edge b (atan dy dx))))))
            (gossip-tank--blobs tank)))

(defun gossip-tank--within (tank loop)
  "The ids of those whose middle is inside LOOP, a list of (X . Y)."
  (cl-loop for b across (gossip-tank--blobs tank)
           for x = (gossip-blob--x b) for y = (gossip-blob--y b)
           for in = nil do
           (cl-loop for (ax . ay) in loop for (bx . by) in (append (cdr loop) (list (car loop)))
                    when (and (not (eq (> ay y) (> by y)))
                              (< x (+ ax (/ (* (- bx ax) (float (- y ay))) (- by ay)))))
                    do (setq in (not in)))
           when in collect (gossip-blob--id b)))

;; Motion

(defun gossip-tank--moving-p (tank)
  "Whether the next picture of TANK will differ from this one."
  (and (not (gossip-tank--still tank))
       (> (length (gossip-tank--blobs tank)) 0)
       (or (< (gossip-tank--time tank) (gossip-tank--until tank)) (gossip-tank--grab tank))
       t))

(defun gossip-tank--changes (tank now)
  "Without motion: how long until somebody in TANK stops talking, or nil."
  (when (gossip-tank--still tank)
    (cl-loop for (_ _ at) in (gossip-tank--talks tank)
             for left = (- (+ at gossip-tank--talk) now)
             when (> left 0) minimize left)))

(defun gossip-tank--advance (tank now)
  "Move TANK on to NOW."
  (let ((talks (gossip-tank--talks tank)))
    (setf (gossip-tank--talks tank) (seq-filter (lambda (talk) (< (- now (nth 2 talk)) gossip-tank--talk)) talks))
    (when (and (gossip-tank--still tank)
               (or (gossip-tank--dirty tank) (/= (length talks) (length (gossip-tank--talks tank)))))
      (setf (gossip-tank--dirty tank) nil)
      (gossip-tank--settle tank now)))
  (if (not (gossip-tank--moving-p tank))
      (setf (gossip-tank--time tank) now)
    ;; Behind by more than this, nobody would see how it got there.
    (setf (gossip-tank--time tank) (max (gossip-tank--time tank) (- now 0.25)))
    (when (<= (+ (gossip-tank--time tank) gossip-tank--step) now)
      (gossip-tank--trade tank)
      (let* ((targets (gossip-tank--targets tank)) (talk (gossip-tank--talking tank)))
        (while (<= (+ (gossip-tank--time tank) gossip-tank--step) now)
          (cl-incf (gossip-tank--time tank) gossip-tank--step)
          (gossip-tank--move tank targets talk)))
      (if (and (null (gossip-tank--talks tank)) (null (gossip-tank--grab tank))
               (cl-every (lambda (b)
                           (and (< (gossip-tank--long (gossip-blob--vx b) (gossip-blob--vy b)) 0.06)
                                (= (gossip-blob--stuck b) 0) (< (- (gossip-blob--full b) (gossip-blob--size b)) 0.05)
                                (cl-every (lambda (v) (< (abs v) (* 0.06 gossip-blob--one))) (gossip-blob--swell b))))
                         (gossip-tank--blobs tank)))
          (when (> (cl-incf (gossip-tank--quiet tank)) 8)
            (setf (gossip-tank--until tank) (gossip-tank--time tank)))
        (setf (gossip-tank--quiet tank) 0)))))

(defun gossip-tank--trade (tank)
  "Two on their way home in TANK swap places if that is shorter for them.
Then they needn't pass each other."
  (let* ((blobs (gossip-tank--blobs tank)) (n (length blobs)) (parties (aref (gossip-tank--targets tank) 0)))
    (cl-flet ((way (b other)
                (+ (expt (- (gossip-blob--x b) (gossip-blob--home-x other)) 2)
                   (expt (- (gossip-blob--y b) (gossip-blob--home-y other)) 2))))
      (dotimes (i n)
        (cl-loop for j from (1+ i) below n
                 for a = (aref blobs i) for b = (aref blobs j) do
                 (when (and (eq (gossip-blob--area a) (gossip-blob--area b))
                            (null (aref parties i)) (null (aref parties j))
                            (< (+ (way a b) (way b a) 4) (+ (way a a) (way b b))))
                   (cl-rotatef (gossip-blob--home-x a) (gossip-blob--home-x b))
                   (cl-rotatef (gossip-blob--home-y a) (gossip-blob--home-y b))))))))

(defun gossip-tank--talking (tank)
  "A vector that says at I * number + J whether blob I and J of TANK talk."
  (let* ((n (length (gossip-tank--blobs tank))) (talk (make-vector (* n n) nil)))
    (pcase-dolist (`(,from ,to) (gossip-tank--talks tank))
      (when-let* ((i (gossip-tank--index tank from)) (j (gossip-tank--index tank to)))
        (aset talk (+ (* i n) j) t)
        (aset talk (+ (* j n) i) t)))
    talk))

(defun gossip-tank--targets (tank)
  "What party each blob of TANK is of, if it talks, and the X and Y it is drawn to.
Whoever is linked through those who talk is of one party."
  (let* ((blobs (gossip-tank--blobs tank)) (n (length blobs)) (w (gossip-tank--w tank)) (h (gossip-tank--h tank))
         (party (make-vector n nil)) (place (make-vector n nil)) (xs (make-vector n 0.0)) (ys (make-vector n 0.0))
         (grab (gossip-tank--grab tank)) spots)
    (pcase-dolist (`(,from ,to ,_ ,where) (reverse (gossip-tank--talks tank)))
      (when-let* ((a (gossip-tank--index tank from)) (b (gossip-tank--index tank to)))
        (let* ((pa (or (aref party a) a)) (pb (or (aref party b) b)) (p (min pa pb)))
          (aset place p (or where (aref place pa) (aref place pb)))
          (aset party a pa)
          (aset party b pb)
          (dotimes (i n)
            (when (memq (aref party i) (list pa pb)) (aset party i p))))))
    ;; Halfway between where they live, and clear of the other parties.
    (dotimes (p n)
      (when-let* ((all (cl-loop for b across blobs for o across party when (eql o p) collect b)))
        (let ((many (float (length all))))
          (push (vector p
                        (or (car (aref place p)) (/ (apply #'+ (mapcar #'gossip-blob--home-x all)) many))
                        (or (cdr (aref place p)) (/ (apply #'+ (mapcar #'gossip-blob--home-y all)) many))
                        (* 1.25 (sqrt (apply #'+ (mapcar (lambda (b) (expt (gossip-blob--size b) 2)) all)))))
                spots))))
    (setq spots (nreverse spots))
    (dotimes (_ 12)
      (cl-loop for (a . rest) on spots do
               (dolist (b rest)
                 (let* ((dx (- (aref b 1) (aref a 1))) (dy (- (aref b 2) (aref a 2))) (d (sqrt (+ (* dx dx) (* dy dy))))
                        (over (/ (- (+ (aref a 3) (aref b 3) gossip-tank--apart) d) 2)))
                   (when (> over 0)
                     (let ((nx (if (< d 0.01) 1.0 (/ dx d))) (ny (if (< d 0.01) 0.0 (/ dy d))))
                       (cl-decf (aref a 1) (* nx over)) (cl-decf (aref a 2) (* ny over))
                       (cl-incf (aref b 1) (* nx over)) (cl-incf (aref b 2) (* ny over)))))))
      (dolist (s spots)
        (cl-flet ((keep (v all) (if (< all (* 2 (aref s 3))) (/ all 2) (max (aref s 3) (min v (- all (aref s 3)))))))
          (aset s 1 (keep (aref s 1) w))
          (aset s 2 (keep (aref s 2) h)))))
    (dotimes (i n)
      (let* ((b (aref blobs i)) (spot (and (aref party i) (seq-find (lambda (s) (eql (aref s 0) (aref party i))) spots)))
             (at (cond ((equal (car grab) (gossip-blob--id b)) (cons (nth 1 grab) (nth 2 grab)))
                       (spot (cons (aref spot 1) (aref spot 2)))
                       ((member (gossip-blob--id b) (gossip-tank--chosen tank)) (gossip-tank--hold tank))
                       (t (cons (gossip-blob--home-x b) (gossip-blob--home-y b))))))
        (aset xs i (car at))
        (aset ys i (cdr at))))
    (vector party xs ys)))

(defun gossip-tank--move (tank targets talk)
  "One step of TANK towards TARGETS, where those who TALK bump."
  (let* ((dt gossip-tank--step) (blobs (gossip-tank--blobs tank)) (n (length blobs))
         (party (aref targets 0)) (xs (aref targets 1)) (ys (aref targets 2)) (time (mod (gossip-tank--time tank) 10000))
         (grab (car (gossip-tank--grab tank))) (chosen (gossip-tank--chosen tank)))
    (dotimes (i n)
      (let* ((b (aref blobs i)) (held (and grab (equal grab (gossip-blob--id b))))
             (picked (and chosen (member (gossip-blob--id b) chosen)))
             (k (cond (held 26.0) ((or (aref party i) picked) 5.0) (t 4.0)))
             (drag (cond (held 7.0) ((aref party i) 1.5) (picked 3.4) (t 3.6)))
             (drift (if (and (aref party i) (not held)) 5.0 0.0))
             (dx (- (aref xs i) (gossip-blob--x b))) (dy (- (aref ys i) (gossip-blob--y b))) (f (exp (- (* drag dt))))
             (vx (* f (+ (gossip-blob--vx b) (* dt (+ (* k dx) (* drift (sin (+ (* time 0.7) (* i 2.1)))))))))
             (vy (* f (+ (gossip-blob--vy b) (* dt (+ (* k dy) (* drift (cos (+ (* time 0.6) (* i 1.3)))))))))
             (stuck (gossip-blob--stuck b)))
        ;; Someone in the way: get small and slip through.
        (setq stuck (cond ((or (aref party i) held picked (< (gossip-tank--long dx dy) 1.5)) 0.0)
                          ((< stuck 0) (min 0.0 (+ stuck dt)))
                          ((> stuck 0.3) -1.5)
                          ((< (gossip-tank--long vx vy) 4) (+ stuck dt))
                          (t 0.0)))
        (setf (gossip-blob--vx b) vx (gossip-blob--vy b) vy (gossip-blob--stuck b) stuck)
        (cl-incf (gossip-blob--size b)
                 (* 5 dt (- (* (gossip-blob--full b) (if (< stuck 0) 0.45 1.0)) (gossip-blob--size b))))))
    (dotimes (i n)
      (cl-loop
       with a = (aref blobs i) for j from (1+ i) below n for b = (aref blobs j)
       for dx = (- (gossip-blob--x b) (gossip-blob--x a)) for dy = (- (gossip-blob--y b) (gossip-blob--y a))
       for d = (gossip-tank--long dx dy) for sizes = (+ (gossip-blob--size a) (gossip-blob--size b)) do
       ;; Whoever has nothing to do with it makes way.
       (let ((nx (/ dx d)) (ny (/ dy d)) (force 0.0) (wa 1.0) (wb 1.0))
         (if (aref talk (+ (* i n) j))
             (let* ((over (- (+ sizes gossip-tank--touch) d))
                    (closing (+ (* nx (- (gossip-blob--vx b) (gossip-blob--vx a))) (* ny (- (gossip-blob--vy b) (gossip-blob--vy a)))))
                    (ma (expt (gossip-blob--size a) 2)) (mb (expt (gossip-blob--size b) 2)))
               (setq force (if (> over 0) (- (* 150 over) (* 2.2 closing)) (* 12 (max over -6.0)))
                     wa (/ mb (+ ma mb)) wb (/ ma (+ ma mb))))
           (let ((over (- (+ sizes gossip-tank--apart 1.0) d)))
             (when (> over 0)
               (setq force (+ (* 60 over) (* 20 over over)))
               (cond ((and (aref party i) (not (aref party j))) (setq wa 0.25))
                     ((and (aref party j) (not (aref party i))) (setq wb 0.25))))))
         (unless (= force 0)
           (cl-decf (gossip-blob--vx a) (* force nx wa dt)) (cl-decf (gossip-blob--vy a) (* force ny wa dt))
           (cl-incf (gossip-blob--vx b) (* force nx wb dt)) (cl-incf (gossip-blob--vy b) (* force ny wb dt))))))
    (seq-doseq (b blobs)
      (let ((k (min 1.0 (/ 90 (gossip-tank--long (gossip-blob--vx b) (gossip-blob--vy b))))))
        (cl-incf (gossip-blob--x b) (* dt (setf (gossip-blob--vx b) (* k (gossip-blob--vx b)))))
        (cl-incf (gossip-blob--y b) (* dt (setf (gossip-blob--vy b) (* k (gossip-blob--vy b)))))))
    (gossip-tank--part tank talk 0.62 2)
    (gossip-tank--press tank talk)
    (seq-doseq (b blobs)
      (gossip-blob--wobble b))
    (gossip-tank--glance tank (* 7 dt))))

(defun gossip-blob--wobble (b)
  "Let the edge of B swing for one step, kept in by its limits."
  (let* ((size (gossip-blob--whole (gossip-blob--size b))) (shape (gossip-blob--shape b)) (ring (gossip-blob--ring b))
         (swell (gossip-blob--swell b)) (limit (gossip-blob--limit b)) (n gossip-blob--points) (low (/ (* 3 size) 10))
         (lost 0) (first (aref ring 0)) (prev (aref ring (1- n))) push)
    (dotimes (k n)
      (let ((rest (/ (* size (aref shape k)) gossip-blob--one)) (r (aref ring k)))
        (setq lost (+ lost (- (* rest rest) (* r r))))))
    (setq push (/ (* 90 lost) (* n size)))
    (dotimes (k n)
      (let* ((r (aref ring k)) (next (if (= k (1- n)) first (aref ring (1+ k)))) (most (aref limit k)) (v (aref swell k))
             ;; There are 60 steps in a second.
             (v (+ v (/ (+ (* -70 (- r (/ (* size (aref shape k)) gossip-blob--one))) (* 260 (- (+ next prev) (* 2 r))) push
                           (/ (* -34 v) 10))
                        60)))
             (new (max low (+ r (/ v 60)))))
        (when (> new most)
          (setq v (- (min v 0) (* 6 (- new most)))
                new most))
        (aset swell k v)
        (aset ring k new)
        (setq prev r)))))

(defun gossip-tank--part (tank talk share times)
  "Move apart who in TANK is closer than SHARE of their sizes allows, TIMES over.
Those who TALK may be closer."
  (let* ((blobs (gossip-tank--blobs tank)) (n (length blobs)) (w (gossip-tank--w tank)) (h (gossip-tank--h tank)))
    (dotimes (_ times)
      (dotimes (i n)
        (cl-loop
         with a = (aref blobs i) for j from (1+ i) below n for b = (aref blobs j)
         for dx = (- (gossip-blob--x b) (gossip-blob--x a)) for dy = (- (gossip-blob--y b) (gossip-blob--y a))
         for d = (sqrt (+ (* dx dx) (* dy dy)))
         for over = (/ (- (+ (* share (+ (gossip-blob--size a) (gossip-blob--size b)))
                             (if (aref talk (+ (* i n) j)) gossip-tank--touch gossip-tank--apart))
                          d)
                       2)
         when (> over 0) do
         (let ((nx (if (< d 0.01) 1.0 (/ dx d))) (ny (if (< d 0.01) 0.0 (/ dy d))))
           (cl-decf (gossip-blob--x a) (* nx over)) (cl-decf (gossip-blob--y a) (* ny over))
           (cl-incf (gossip-blob--x b) (* nx over)) (cl-incf (gossip-blob--y b) (* ny over)))))
      (seq-doseq (b blobs)
        (let ((edge (+ 0.6 (* (max share 0.62) (gossip-blob--size b)))))
          (setf (gossip-blob--x b) (max edge (min (gossip-blob--x b) (max edge (- w edge))))
                (gossip-blob--y b) (max edge (min (gossip-blob--y b) (max edge (- h edge))))))))))

(defun gossip-tank--press (tank talk)
  "Work out what the others and the walls leave of each in TANK."
  (let* ((blobs (gossip-tank--blobs tank)) (n (length blobs)))
    (seq-doseq (b blobs)
      (fillarray (gossip-blob--limit b) gossip-blob--far)
      (let ((x (gossip-blob--x b)) (y (gossip-blob--y b)) (far (* 1.5 (gossip-blob--size b))))
        ;; A wall that is far away leaves everything.
        (when (< x far) (gossip-blob--press b -1.0 0.0 (- x 0.6)))
        (when (< (- (gossip-tank--w tank) x) far) (gossip-blob--press b 1.0 0.0 (- (gossip-tank--w tank) x 0.6)))
        (when (< y far) (gossip-blob--press b 0.0 -1.0 (- y 0.6)))
        (when (< (- (gossip-tank--h tank) y) far) (gossip-blob--press b 0.0 1.0 (- (gossip-tank--h tank) y 0.6)))))
    (dotimes (i n)
      (cl-loop
       with a = (aref blobs i) for j from (1+ i) below n for b = (aref blobs j)
       for dx = (- (gossip-blob--x b) (gossip-blob--x a)) for dy = (- (gossip-blob--y b) (gossip-blob--y a))
       for d = (gossip-tank--long dx dy) for sizes = (+ (gossip-blob--size a) (gossip-blob--size b))
       for gap = (if (aref talk (+ (* i n) j)) gossip-tank--touch gossip-tank--apart)
       ;; One that is squeezed can be much longer than wide.
       when (< d (+ (* 2 sizes) gap)) do
       (let ((nx (/ dx d)) (ny (/ dy d)) (share (/ (* d (gossip-blob--size a)) sizes)))
         (gossip-blob--press a nx ny (- share (/ gap 2)))
         (gossip-blob--press b (- nx) (- ny) (- d share (/ gap 2))))))))

(defun gossip-tank--glance (tank k)
  "Turn the eyes of those in TANK to whom they talk to, K of the way."
  (seq-doseq (b (gossip-tank--blobs tank))
    (let* ((id (gossip-blob--id b)) (x 0.0) (y 0.0)
           (last (seq-find (lambda (talk) (or (equal (car talk) id) (equal (cadr talk) id))) (gossip-tank--talks tank))))
      (when-let* ((other (and last (gossip-tank--find tank (if (equal (car last) id) (cadr last) (car last))))))
        (let* ((dx (- (gossip-blob--x other) (gossip-blob--x b))) (dy (- (gossip-blob--y other) (gossip-blob--y b)))
               (d (gossip-tank--long dx dy)))
          (setq x (/ dx d) y (/ dy d))))
      (cl-incf (gossip-blob--look-x b) (* k (- x (gossip-blob--look-x b))))
      (cl-incf (gossip-blob--look-y b) (* k (- y (gossip-blob--look-y b)))))))

(defun gossip-tank--settle (tank now)
  "Put everyone in TANK where they would end up, at once."
  (setf (gossip-tank--time tank) now)
  (let* ((blobs (gossip-tank--blobs tank)) (n (length blobs)) (talk (gossip-tank--talking tank))
         (targets (gossip-tank--targets tank)) (xs (aref targets 1)) (ys (aref targets 2)))
    (dotimes (i n)
      (let ((b (aref blobs i)))
        ;; Two in one place part in some direction: not all in the same.
        (setf (gossip-blob--size b) (gossip-blob--full b) (gossip-blob--stuck b) 0.0
              (gossip-blob--vx b) 0.0 (gossip-blob--vy b) 0.0
              (gossip-blob--x b) (+ (aref xs i) (* 0.1 (cos (* i 2.4))))
              (gossip-blob--y b) (+ (aref ys i) (* 0.1 (sin (* i 2.4)))))))
    (dotimes (_ 150)
      (dotimes (i n)
        (let ((b (aref blobs i)))
          (cl-incf (gossip-blob--x b) (* 0.04 (- (aref xs i) (gossip-blob--x b))))
          (cl-incf (gossip-blob--y b) (* 0.04 (- (aref ys i) (gossip-blob--y b))))))
      (pcase-dolist (`(,from ,to) (gossip-tank--talks tank))
        (when-let* ((a (gossip-tank--find tank from)) (b (gossip-tank--find tank to)))
          (let ((dx (* 0.1 (- (gossip-blob--x b) (gossip-blob--x a)))) (dy (* 0.1 (- (gossip-blob--y b) (gossip-blob--y a)))))
            (cl-incf (gossip-blob--x a) dx) (cl-incf (gossip-blob--y a) dy)
            (cl-decf (gossip-blob--x b) dx) (cl-decf (gossip-blob--y b) dy))))
      (gossip-tank--part tank talk 1.0 1))
    (gossip-tank--part tank talk 1.0 30)
    (gossip-tank--press tank talk)
    (seq-doseq (b blobs)
      (fillarray (gossip-blob--swell b) 0)
      (let ((size (gossip-blob--size b)) (shape (gossip-blob--shape b)))
        (dotimes (k gossip-blob--points)
          (aset (gossip-blob--ring b) k
                (max (gossip-blob--whole (* 0.3 size))
                     (min (round (* size (aref shape k))) (aref (gossip-blob--limit b) k)))))))
    (gossip-tank--glance tank 1.0)))

;;; The page

(defconst gossip-blobs--name "*gossip everyone*")
(defconst gossip-blobs--words-last 2.6 "How long the words of a message stay with those who talk.")
(defconst gossip-blobs--together 2.0 "What you say to several within this time is one line.")
(defconst gossip-blobs--kept 200 "Messages kept to look back at.")
(defconst gossip-blobs--most 20 "As many blobs as can be told apart.")

(defvar-local gossip-blobs--lines 3 "How many lines of what was said, or of files, are shown.")
(defvar-local gossip-blobs--tank nil)
(defvar-local gossip-blobs--at nil "Whom the keys are on.")
(defvar-local gossip-blobs--recent nil "What was said in all conversations, the newest first.")
(defvar-local gossip-blobs--groups nil)
(defvar-local gossip-blobs--draft "" "Written to those who are chosen, but not sent.")
(defvar-local gossip-blobs--said nil "The message whose words are shown, and since when, as a cons.")
(defvar-local gossip-blobs--place nil "Where the words fitted last, one of `gossip-blobs--places'.")
(defvar-local gossip-blobs--touches nil
  "Who wrote to whom, when, and where that belongs, until both have a place.
The newest first; each as `gossip-tank--said' takes it.")
(defvar-local gossip-blobs--told nil "Alist of who was just told to where they were gathered, and when.")
(defvar-local gossip-blobs--more 0 "How many there was no room for.")
(defvar-local gossip-blobs--hand nil "What the pressed mouse is on: `loop', or (ID X Y MOVED).")
(defvar-local gossip-blobs--loop nil "What the mouse draws, the last point first.")
(defvar-local gossip-blobs--picture nil "The picture on screen, if any.")
(defvar-local gossip-blobs--timer nil "The next picture, as (TIMER . WHEN).")
(defvar-local gossip-blobs--wait 0.0 "No picture before this time.")

(defvar gossip-everyone-mode-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map (make-composed-keymap button-buffer-map special-mode-map))
    (dolist (key '("<right>" "<down>" "n" "TAB")) (define-key map (kbd key) #'gossip-blobs-next))
    (dolist (key '("<left>" "<up>" "p" "<backtab>")) (define-key map (kbd key) #'gossip-blobs-previous))
    (define-key map (kbd "SPC") #'gossip-blobs-choose)
    (define-key map (kbd "a") #'gossip-blobs-choose-all)
    (define-key map (kbd "RET") #'gossip-blobs-enter)
    (define-key map (kbd "g") #'gossip-blobs-group)
    (define-key map (kbd "l") #'gossip-blobs-label)
    (define-key map (kbd "c") #'gossip-blobs-colour)
    (define-key map (kbd "f") #'gossip-transfers)
    (define-key map (kbd "q") #'gossip-blobs-quit)
    (define-key map (kbd "?") #'gossip-menu)
    map)
  "Keymap for `gossip-everyone-mode'.")

(defvar gossip-blobs--picture-map
  (let ((map (make-sparse-keymap)))
    (define-key map [down-mouse-1] #'gossip-blobs-mouse)
    (define-key map [double-down-mouse-1] #'gossip-blobs-mouse)
    map)
  "Keymap on the picture.")

(define-derived-mode gossip-everyone-mode special-mode "Gossip-Everyone"
  "Everyone at once: whoever talks, touches.
Draw a loop round those you want to write to, or choose them with \\<gossip-everyone-mode-map>\\[gossip-blobs-choose];
\\[gossip-blobs-enter] writes to them.
\\{gossip-everyone-mode-map}"
  (setq-local truncate-lines t)
  (setq gossip-blobs--tank (gossip-tank--make))
  (add-hook 'window-size-change-functions #'gossip-blobs--resized nil t)
  (add-hook 'window-buffer-change-functions #'gossip-blobs--resized nil t))

;;;###autoload
(defun gossip-everyone ()
  "Show everyone at once, who talks to whom, and write to several of them."
  (interactive)
  (gossip-ensure)
  (pop-to-buffer-same-window (get-buffer-create gossip-blobs--name))
  (unless (eq major-mode 'gossip-everyone-mode)
    (gossip-everyone-mode))
  (let ((buffer (current-buffer)))
    ;; An older gossipd doesn't know this: then there is only what comes.
    (gossip-ui--ask 'msg/recent '(:limit 50)
                    (lambda (all)
                      (when (buffer-live-p buffer)
                        (with-current-buffer buffer (gossip-blobs--before all))))
                    #'ignore))
  (gossip-ui--fetch)
  (gossip-blobs--draw))

(defun gossip-blobs--files-p ()
  "Whether this is the side of the page that shows files."
  (derived-mode-p 'gossip-transfers-mode))

(defmacro gossip-blobs--on-page (&rest body)
  "Run BODY on the page, if there is one."
  (declare (indent 0))
  `(when-let* ((buffer (get-buffer gossip-blobs--name)))
     (with-current-buffer buffer ,@body)))

;; What arrives

(defun gossip-blobs--note (method params)
  "Show on the page what METHOD with PARAMS tells.  Others may want it, too."
  (with-demoted-errors "gossip: %S"
    (gossip-blobs--on-page
      (pcase method
        ((or 'msg/received 'msg/sent) (gossip-blobs--arrived params))
        ('msg/delivered (gossip-blobs--delivered params))
        ('group/changed (gossip-blobs--ask-groups)))))
  (eq method 'group/changed))

(defun gossip-blobs--known (msg)
  "What is known already of MSG."
  (let ((key (gossip-ui--key msg)))
    (seq-find (lambda (m) (equal (gossip-ui--key m) key)) gossip-blobs--recent)))

(defun gossip-blobs--keep (all)
  "Keep the messages ALL, the newest first."
  (setq gossip-blobs--recent (seq-take all gossip-blobs--kept)))

(defun gossip-blobs--before (all)
  "ALL that was said before we came, the oldest first."
  (gossip-blobs--keep
   (append gossip-blobs--recent
           (seq-filter (lambda (m) (and (gossip-ui--shown-p m) (not (gossip-blobs--known m)))) (nreverse (append all nil)))))
  (gossip-blobs--go))

(defun gossip-blobs--arrived (msg)
  "MSG was sent or received just now."
  (when (and (gossip-ui--shown-p msg) (not (gossip-blobs--known msg)))
    (let ((there (or (not (gossip-ui--sent-p msg)) (gossip-ui--ours-p (gossip-ui--to msg)))))
      (setq msg (append (list :delivered (if there t :json-false)) msg))
      (gossip-blobs--keep (cons msg gossip-blobs--recent))
      (when (and there (not (gossip-ui--true (plist-get msg :held))))
        (gossip-blobs--touch msg)))
    (gossip-blobs--go)))

(defun gossip-blobs--delivered (params)
  "They have the message PARAMS is about."
  (when-let* ((msg (gossip-blobs--known (append params (list :id (plist-get params :msg-id)))))
              ((not (gossip-ui--true (plist-get msg :delivered)))))
    (plist-put msg :delivered t)
    (gossip-blobs--touch msg)
    (gossip-blobs--go)))

(defun gossip-blobs--touch (msg)
  "Let who wrote MSG bump whoever got it."
  (unless (gossip-blobs--files-p) (gossip-blobs--bump msg)))

(defun gossip-blobs--bump (msg)
  "Let who wrote MSG bump whoever got it, and show the words."
  (let* ((now (float-time)) (to (gossip-ui--to msg))
         (told (and (gossip-ui--mine-p msg) (cdr (assoc to gossip-blobs--told)))))
    (setq gossip-blobs--told (assoc-delete-all to gossip-blobs--told)
          gossip-blobs--said (cons msg now) gossip-blobs--place nil)
    (push (list (gossip-ui--from msg) to now (and told (< (- now (cdr told)) gossip-tank--talk) (car told)))
          gossip-blobs--touches)))

(defun gossip-blobs--on (now move)
  "Let those who talked touch, and if MOVE, everyone move on to NOW."
  (dolist (touch (nreverse gossip-blobs--touches)) (apply #'gossip-tank--said gossip-blobs--tank touch))
  (setq gossip-blobs--touches nil)
  (when move (gossip-tank--advance gossip-blobs--tank now)))

(defun gossip-blobs--ask-groups ()
  "Ask which groups there are."
  (let ((buffer (current-buffer)))
    (gossip-ui--ask 'group/list nil
                    (lambda (groups)
                      (when (buffer-live-p buffer)
                        (with-current-buffer buffer
                          (setq gossip-blobs--groups
                                (mapcar (lambda (g) (list :name (gossip-ui--line (plist-get g :name))
                                                          :only (gossip-ui--true (plist-get g :only))
                                                          :members (append (plist-get g :members) nil)))
                                        groups))
                          (gossip-blobs--go))))
                    #'ignore)))

(defun gossip-blobs--refresh ()
  "It is time to ask what changed."
  (gossip-blobs--on-page (gossip-blobs--ask-groups)))

(defun gossip-blobs--changed ()
  "Who is there, or what they are called, may have changed."
  (gossip-blobs--on-page (gossip-blobs--go)))

(add-hook 'gossip-notification-functions #'gossip-blobs--note)
(add-hook 'gossip-ui-refresh-functions #'gossip-blobs--refresh)
(add-hook 'gossip-ui-draw-functions #'gossip-blobs--changed)

;; When to draw

(defun gossip-blobs--next ()
  "In how many seconds there is something new to see, or nil."
  (let ((now (float-time)))
    (cond
     ((gossip-tank--moving-p gossip-blobs--tank) 0.0)
     ((and (gossip-blobs--files-p) (gossip-transfers--moves-p)) 0.1)
     (t
      (cl-loop for left in (list (gossip-tank--changes gossip-blobs--tank now)
                                 (and gossip-blobs--said
                                      (- (+ (cdr gossip-blobs--said) gossip-blobs--words-last) now)))
               when (and left (> left 0)) minimize left)))))

(defun gossip-blobs--go (&rest _)
  "Draw the page soon."
  (gossip-blobs--in 0.0))

(defun gossip-blobs--resized (&rest _)
  "Fit the page to its window.  Before Emacs 31, any buffer may be current."
  (when-let* ((buffer (get-buffer gossip-blobs--name)))
    (with-current-buffer buffer (gossip-blobs--go))))

(defun gossip-blobs--in (seconds)
  "Draw the page in SECONDS, or sooner if that was the plan."
  (let ((at (max gossip-blobs--wait (+ seconds (float-time)))))
    (when (or (not gossip-blobs--timer) (< at (cdr gossip-blobs--timer)))
      (when gossip-blobs--timer (cancel-timer (car gossip-blobs--timer)))
      (setq gossip-blobs--timer
            (cons (run-at-time (max 0 (- at (float-time))) nil #'gossip-blobs--tick (current-buffer)) at)))))

(defun gossip-blobs--tick (buffer)
  "Draw BUFFER, and come back when there is something new to see.
Whoever types comes first, and no more than half of the time goes into this."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (setq gossip-blobs--timer nil)
      (let ((start (float-time)))
        (cond ((not (get-buffer-window buffer 'visible))
               (gossip-blobs--on start (not (gossip-tank--still gossip-blobs--tank)))
               (when (gossip-tank--moving-p gossip-blobs--tank) (gossip-blobs--in 1.0)))
              ((input-pending-p) (gossip-blobs--in 0.05))
              (t (gossip-blobs--draw)
                 (redisplay)
                 (let ((now (float-time)))
                   (setq gossip-blobs--wait (+ now (max (- now start) (- 0.05 (- now start))))))
                 (when-let* ((next (gossip-blobs--next)))
                   (gossip-blobs--in (+ next 0.01)))))))))

(defun gossip-blobs--space ()
  "The room for blobs, W by H, and the pixels of one unit; nil if there is none."
  (when-let* (((gossip-ui--graphic-p))
              (window (or (get-buffer-window) (get-buffer-window nil 'visible)))
              (z (float (frame-char-width (window-frame window))))
              (w (/ (- (window-body-width window t) z) z))
              ;; The logo above, and what is said and the keys below.
              (h (/ (- (window-body-height window t)
                       (* (+ 8 gossip-blobs--lines) (frame-char-height (window-frame window))))
                    z))
              ((and (>= w 60) (>= h 20))))
    (list w h z)))

(defun gossip-blobs--draw ()
  "Draw the page now."
  (let ((space (gossip-blobs--space)))
    (gossip-blobs--people space)
    ;; In a list nobody has a place.
    (gossip-blobs--on (float-time) space)
    (setq cursor-type (and (not space) 'box))
    (gossip-ui--redraw (lambda () (gossip-blobs--write space)))
    (if (not space)
        (gossip-blobs--to-row)
      (let ((data (gossip-blobs--svg (nth 2 space))) (old gossip-blobs--picture)
            (at (text-property-any (point-min) (point-max) 'gossip-picture t)))
        (unless (equal data (plist-get (cdr old) :data))
          (setq gossip-blobs--picture (create-image data 'svg t :scale 1)))
        (when at
          (unless (eq (get-text-property at 'display) gossip-blobs--picture)
            (with-silent-modifications
              (put-text-property at (1+ at) 'display gossip-blobs--picture))))
        (when (and old (not (eq old gossip-blobs--picture)))
          (image-flush old t))))))

(defun gossip-blobs--people (space)
  "Let everyone there is room for in SPACE live in the tank."
  (let* ((said (make-hash-table :test #'equal))
         (rank (lambda (p)
                 (let ((id (plist-get p :id)))
                   ;; `last' leaves out what others said to our agents.
                   (list (cond ((member id (gossip-tank--chosen gossip-blobs--tank)) 2)
                               ((gossip-ui--true (plist-get p :online)) 1)
                               (t 0))
                         (max (if-let* ((last (plist-get p :last))) (gossip-ui--ts last) 0) (gethash id said 0))
                         id))))
         (all (progn
                (if (gossip-blobs--files-p)
                    (pcase-dolist (`(,id . ,at) (reverse (gossip-transfers--last))) (puthash id at said))
                  (dolist (m (reverse gossip-blobs--recent))
                    (puthash (gossip-ui--from m) (gossip-ui--ts m) said)
                    (puthash (gossip-ui--to m) (gossip-ui--ts m) said)))
                (mapcar #'cdr
                        (sort (mapcar (lambda (p) (cons (funcall rank p) p))
                                      ;; Files go from device to device, whoever sends them.
                                      (if (gossip-blobs--files-p) (seq-filter #'gossip-ui--human-p gossip-ui--people) gossip-ui--people))
                              (pcase-lambda (`((,a ,at ,id) . ,_) `((,b ,bt ,other) . ,_))
                                (cond ((/= a b) (> a b)) ((/= at bt) (> at bt)) (t (string< id other))))))))
         (w (or (nth 0 space) 100.0)) (h (or (nth 1 space) 60.0))
         (n (length all))
         (who (lambda (n)
                (cons (list (or gossip--node-id "") nil t nil)
                      ;; Always in the same place, and those of a group after each other.
                      (mapcar #'cdr
                              (seq-sort-by
                               #'car #'string<
                               (mapcar (lambda (p)
                                         (let* ((id (plist-get p :id)) (here (gossip-ui--own-p p))
                                                (group (plist-get (gossip-blobs--group-of id) :name)))
                                           (list (cond (group (format "1%s\0%s" group id)) (here (concat "0" id)) (t (concat "2" id)))
                                                 id (gossip-ui--agent-p p) here group)))
                                       (seq-take all n))))))))
    (when space
      (setq n (min n (1- gossip-blobs--most)))
      (while (and (> n 1) (< (cdr (gossip-tank--room (funcall who n) w h)) 3.0))
        (setq n (1- n))))
    (setq gossip-blobs--more (- (length all) n))
    (setf (gossip-tank--still gossip-blobs--tank) (not (and space gossip-animate)))
    (gossip-tank--set gossip-blobs--tank (funcall who n) w h (float-time))
    (unless (gossip-tank--find gossip-blobs--tank gossip-blobs--at)
      (setq gossip-blobs--at nil))))

;; In words

(defun gossip-blobs--names (ids &optional max)
  "What IDS are called, as \"claude, docs and sam/rev\".
With MAX, as many as fit in that many columns; the first may be cut."
  (let* ((names (mapcar (lambda (id) (gossip-ui--called id id)) ids)) (n (length names)) (shown n) all)
    (while (progn
             (setq all (cond ((= shown n) (if (cdr names) (concat (string-join (butlast names) ", ") " and " (car (last names)))
                                            (or (car names) "")))
                             (t (format "%s and %d more" (string-join (seq-take names shown) ", ") (- n shown)))))
             (and max (> (string-width all) max) (> shown 1)))
      (setq shown (1- shown)))
    (if max (truncate-string-to-width all max nil nil "…") all)))

(defun gossip-blobs--said-last (most)
  "The MOST lines of what was said last, the oldest first.
Each is a list of messages, as what you say to several at once is one line.
With some chosen, only what is from or to them."
  (let ((chosen (gossip-tank--chosen gossip-blobs--tank)) lines)
    (cl-loop
     for m in gossip-blobs--recent
     when (or (null chosen) (member (gossip-ui--from m) chosen) (member (gossip-ui--to m) chosen)) do
     (let ((new (car (last (car lines)))))
       (cond ((and new (gossip-ui--mine-p new) (gossip-ui--mine-p m) (equal (plist-get new :body) (plist-get m :body))
                   (< (- (gossip-ui--ts new) (gossip-ui--ts m)) gossip-blobs--together))
              (push m (car lines)))
             ((= (length lines) most) (cl-return))
             (t (push (list m) lines)))))
    lines))

(defun gossip-blobs--words (m)
  "What message M says, on one line.
No more of it than could be shown: it may be very long."
  (let ((body (or (plist-get m :body) "")) (kind (plist-get m :kind)))
    (gossip-ui--said kind (if (or (equal kind "doc-invite") (<= (length body) 1000)) body (substring body 0 1000)))))

(defun gossip-blobs--coloured (id name)
  "What whoever has ID and NAME is called, in their colour."
  (propertize (gossip-ui--called id name)
              'face (if (equal id gossip--node-id) 'gossip-title-face (list :foreground (gossip-ui--tint id) :weight 'bold))))

(defun gossip-blobs--write-line (all)
  "Insert the message that ALL are, to one or several."
  (let* ((m (car all)) (to (gossip-ui--to m))
         (waits (seq-remove (lambda (m) (or (plist-get m :failed) (not (eq (plist-get m :delivered) :json-false)))) all))
         (note (cond ((seq-some (lambda (m) (stringp (plist-get m :failed))) all) "not sent")
                     ((gossip-ui--true (plist-get m :held))
                      (format "held back from %s" (gossip-ui--called to (plist-get m :to-name))))
                     (waits (format "waiting for %s" (gossip-blobs--names (mapcar #'gossip-ui--to waits) 24)))
                     (t (gossip-ui--when (gossip-ui--ts m))))))
    (insert "  " (gossip-blobs--coloured (gossip-ui--from m) (plist-get m :from-name)) (gossip-ui--dim " → ")
            (if (cdr all) (propertize (gossip-blobs--names (mapcar #'gossip-ui--to all) 48) 'face 'gossip-title-face)
              (gossip-blobs--coloured to (plist-get m :to-name)))
            "  ")
    (insert (truncate-string-to-width (gossip-blobs--words m)
                                      (max 8 (- (gossip-ui--width) (current-column) (string-width note) 4)) nil nil "…")
            (gossip-ui--right (gossip-ui--dim note)) "\n")))

(defun gossip-blobs--write-row (id)
  "Insert a line about whoever has ID, where there are no blobs."
  (let* ((person (gossip-ui--person id)) (start (point)) (unread (or (plist-get person :unread) 0))
         (with (gossip-tank--with gossip-blobs--tank id (float-time)))
         (group (gossip-blobs--group-of id)))
    (insert (if (member id (gossip-tank--chosen gossip-blobs--tank)) (propertize "✓ " 'face 'gossip-accent-face) "  ")
            (gossip-ui--dot person) " " (gossip-blobs--coloured id nil)
            (if (> unread 0) (propertize (format "  %d new" unread) 'face 'gossip-accent-face) "")
            (if with (format "  talking to %s" (string-join (mapcar (lambda (id) (if (equal id gossip--node-id) "you" (gossip-ui--called id id)))
                                                                    with)
                                                            ", "))
              "")
            (if group (gossip-ui--right (gossip-ui--dim (concat "in " (plist-get group :name)))) "")
            "\n")
    (add-text-properties start (point) (list 'gossip-id id 'gossip-person id))))

(defun gossip-blobs--write (space)
  "Insert the page: a place for the picture if there is SPACE, or else rows."
  (gossip-ui--draw-logo)
  (if space
      (insert (propertize " " 'gossip-picture t 'keymap gossip-blobs--picture-map) "\n")
    (insert "\n")
    (seq-doseq (b (gossip-tank--blobs gossip-blobs--tank))
      (unless (equal (gossip-blob--id b) gossip--node-id)
        (gossip-blobs--write-row (gossip-blob--id b)))))
  (insert (propertize "\n" 'face 'gossip-rule-face))
  (if (gossip-blobs--files-p) (gossip-transfers--write)
    (gossip-blobs--write-said space)))

(defun gossip-blobs--write-said (space)
  "Insert what was said last, and what can be done, with SPACE for blobs or not."
  (let ((chosen (gossip-tank--chosen gossip-blobs--tank)) (at (gossip-ui--person gossip-blobs--at))
        (lines (gossip-blobs--said-last gossip-blobs--lines)))
    (mapc #'gossip-blobs--write-line lines)
    ;; What is below stays where it is.
    (insert (make-string (- gossip-blobs--lines (length lines)) ?\n))
    (insert "  "
            (cond (chosen (concat (propertize (concat "To " (gossip-blobs--names chosen (- (gossip-ui--width) 26))) 'face 'gossip-title-face)
                                  (gossip-ui--dim "   RET writes to them")))
                  (at (concat (gossip-ui--mark gossip-blobs--at) " " (propertize (gossip-ui--full-name at) 'face 'gossip-title-face) "  "
                              (gossip-ui--dim (string-join (append (gossip-talks--trusted (plist-get at :id))
                                                                        (remove "" (list (gossip-ui--line (plist-get at :about)) (gossip-ui--how at)))) ", "))))
                  (space (gossip-ui--dim "Draw a loop round those you want to write to, or choose them with ← → and SPC."))
                  (t (gossip-ui--dim "Choose those you want to write to with n, p and SPC.")))
            "\n\n  ")
    (gossip-blobs--write-keys
     `(("SPC" "choose" gossip-blobs-choose) ("RET" ,(if chosen "write" "open") gossip-blobs-enter) ("f" "files" gossip-transfers)
       ("g" "group" gossip-blobs-group) ("l" "label" gossip-blobs-label) ("c" "colour" gossip-blobs-colour)
       ("a" "all" gossip-blobs-choose-all) ("q" ,(if chosen "let go" "back") gossip-blobs-quit)
       ("?" "more" gossip-menu)))))

(defun gossip-blobs--write-keys (keys)
  "Insert KEYS as buttons, each a list of the key, what it does, and the command."
  (pcase-dolist (`(,key ,does ,command) keys)
    (insert-text-button (concat (propertize key 'face 'gossip-title-face) " " (gossip-ui--dim does))
                        'face nil 'follow-link t 'skip t 'action (lambda (_) (call-interactively command)))
    (insert "   ")))

(defun gossip-blobs--to-row ()
  "Move to the row of whom the keys are on."
  (when-let* ((region (and gossip-blobs--at (gossip-ui--region-of gossip-blobs--at))))
    (goto-char (car region))
    (dolist (w (get-buffer-window-list nil nil t)) (set-window-point w (point)))))

;; As a picture.  It counts in tenths of a pixel, so that whole numbers do.

(defvar gossip-blobs--f 100.0 "How many tenths of a pixel one unit is, while drawing.")

(defun gossip-blobs--n (units)
  "UNITS as the picture counts."
  (number-to-string (round (* gossip-blobs--f units))))

(defun gossip-blobs--xml (s)
  "S for within a picture, without what would break it."
  (let ((s (replace-regexp-in-string "[^\u0020-\ud7ff\ue000-\ufffd\U00010000-\U0010ffff]" "" s)))
    (dolist (c '(("&" . "&amp;") ("<" . "&lt;") (">" . "&gt;")) s)
      (setq s (string-replace (car c) (cdr c) s)))))

(defun gossip-blobs--mix (a b k)
  "Colour A with K of B in it."
  (apply #'color-rgb-to-hex
         (append (cl-mapcar (lambda (a b) (+ (* (- 1 k) a) (* k b))) (color-name-to-rgb a) (color-name-to-rgb b)) '(2))))

(defun gossip-blobs--colours (id)
  "The colours of the inside, the edge and the name of the blob with ID."
  (let* ((person (gossip-ui--person id)) (me (equal id gossip--node-id))
         (fg (gossip-ui--colour 'default)) (bg (gossip-ui--colour 'default t))
         (light (eq (frame-parameter nil 'background-mode) 'light)))
    (if (if me (gossip--live-p) (gossip-ui--true (plist-get person :online)))
        (let ((hue (if me fg (gossip-ui--tint id))))
          (if light (list hue (gossip-blobs--mix hue fg 0.35) bg)
            (list (gossip-blobs--mix hue bg 0.2) hue bg)))
      (let ((dim (gossip-ui--colour 'gossip-dim-face)))
        (list (gossip-blobs--mix dim bg 0.65) (gossip-blobs--mix dim bg 0.4) fg)))))

(defun gossip-blobs--svg-text (x y s colour &optional bold anchor)
  "S in COLOUR with its middle at Y, and at X that of the text, or its ANCHOR."
  (format "<text x='%s' y='%s' text-anchor='%s' fill='%s'%s>%s</text>"
          (gossip-blobs--n x) (gossip-blobs--n (+ y 0.55)) (or anchor "middle") colour
          (if bold " font-weight='bold'" "") (gossip-blobs--xml s)))

(defun gossip-blobs--svg-box (x y w h round more)
  "A box at X, Y, W by H, with ROUND corners, and MORE that is said about it."
  (format "<rect x='%s' y='%s' width='%s' height='%s' rx='%s' %s/>" (gossip-blobs--n x) (gossip-blobs--n y)
          (gossip-blobs--n (max 0 w)) (gossip-blobs--n (max 0 h)) (gossip-blobs--n round) more))

(defun gossip-blobs--outline (b)
  "The outline of the blob B, as a path without corners."
  (let* ((n gossip-blob--points) (ring (gossip-blob--ring b)) (f (round gossip-blobs--f)) (one (* gossip-blob--one gossip-blob--one))
         (x (round (* gossip-blobs--f (gossip-blob--x b)))) (y (round (* gossip-blobs--f (gossip-blob--y b))))
         (xs (make-vector n 0)) (ys (make-vector n 0)) out)
    (dotimes (k n)
      (aset xs k (+ x (/ (* f (aref ring k) (aref gossip-blob--cos k)) one)))
      (aset ys k (+ y (/ (* f (aref ring k) (aref gossip-blob--sin k)) one))))
    (cl-flet ((halfway (k)
                (let ((next (if (= k (1- n)) 0 (1+ k))))
                  (push (number-to-string (/ (+ (aref xs k) (aref xs next)) 2)) out)
                  (push " " out)
                  (push (number-to-string (/ (+ (aref ys k) (aref ys next)) 2)) out))))
      (push "M" out)
      (halfway (1- n))
      (dotimes (k n)
        (push "Q" out) (push (number-to-string (aref xs k)) out)
        (push " " out) (push (number-to-string (aref ys k)) out) (push " " out)
        (halfway k)))
    (push "Z" out)
    (apply #'concat (nreverse out))))

(defun gossip-blobs--svg-blob (b now)
  "The blob B at NOW."
  (pcase-let* ((id (gossip-blob--id b)) (person (gossip-ui--person id)) (`(,inside ,edge ,ink) (gossip-blobs--colours id))
               (x (gossip-blob--x b)) (y (gossip-blob--y b)) (size (gossip-blob--size b))
               (chosen (member id (gossip-tank--chosen gossip-blobs--tank))) (here (equal id gossip-blobs--at))
               (accent (gossip-ui--colour 'gossip-accent-face)) (bg (gossip-ui--colour 'default t))
               (moving (gossip-tank--moving-p gossip-blobs--tank)) (outline (gossip-blobs--outline b))
               (flash (if moving (max 0 (- 1 (/ (- now (gossip-blob--hit b)) 0.5))) 0))
               (unread (or (plist-get person :unread) 0))
               (name (concat (if chosen "✓ " "") (truncate-string-to-width (gossip-ui--called id id) (floor (+ 2 (* 2 size))) nil nil "…")))
               (below (if (gossip-blob--agent b) (* 0.36 size) 0))
               (fill (and (gossip-blobs--files-p) (gossip-transfers--fill id))) (level (and fill (+ y (* size (- 1 (* 2 fill))))))
               (plain (if fill (gossip-blobs--mix inside bg 0.7) inside)))
    (concat
     (format "<path fill='%s' stroke='%s' stroke-width='%s' d='%s'/>" plain (if chosen accent edge)
             (gossip-blobs--n (if chosen 0.6 0.35)) outline)
     (when fill
       ;; As full as what is on its way to them is there.
       (format "<clipPath id='level%s'>%s</clipPath><path fill='%s' clip-path='url(#level%s)' d='%s'/>" (gossip-blobs--n x)
               (gossip-blobs--svg-box (- x (* 2 size)) level (* 4 size) (* 4 size) 0 "") inside (gossip-blobs--n x) outline))
     (format "<ellipse cx='%s' cy='%s' rx='%s' ry='%s' fill='#fff' opacity='.45'/>" (gossip-blobs--n (- x (* 0.42 size)))
             (gossip-blobs--n (- y (* 0.52 size))) (gossip-blobs--n (* 0.13 size)) (gossip-blobs--n (* 0.085 size)))
     (when (gossip-blob--agent b)
       ;; As in its icon; at rest nobody blinks.
       (let* ((face (cond (moving (car (gossip-ui--face person now))) ((gossip-ui--true (plist-get person :online)) 'open) (t 'closed)))
              (u (* 0.12 size)) (tall (if (eq face 'closed) (* 0.5 u) (* 2.1 u)))
              (ex (+ x (* 0.26 size (pcase face ('left -1) ('right 1) (_ (gossip-blob--look-x b))))))
              (ey (+ y (* -0.3 size) (* 0.14 size (gossip-blob--look-y b)))))
         (mapconcat (lambda (side) (gossip-blobs--svg-box (+ ex (* side 1.5 u) (* -0.5 u)) (- ey (/ tall 2)) u tall 0 (format "fill='%s'" ink)))
                    '(-1 1) "")))
     (when (> flash 0)
       (format "<path fill='#fff' opacity='%.2f' d='%s'/>" (* 0.35 flash) outline))
     (when here
       (let ((w (+ 1.0 (string-width name)))) (gossip-blobs--svg-box (- x (/ w 2)) (+ y below -0.95) w 1.9 0.4 (format "fill='%s'" accent))))
     (gossip-blobs--svg-text x (+ y below) name (cond (here bg) ((and fill (> level y)) (gossip-ui--colour 'default)) (t ink)) t)
     (when fill
       (gossip-blobs--svg-text x (+ y 1.9) (format "%d%%" (floor (* 100 fill))) (if (> level (+ y 1.9)) (gossip-ui--colour 'default) ink)))
     (when (> unread 0)
       (let* ((s (number-to-string (min unread 99))) (w (+ 1.4 (length s))) (at (+ x (* 0.7 size))) (up (max 1.1 (- y (* 0.75 size)))))
         (concat (gossip-blobs--svg-box (- at (/ w 2)) (- up 1.0) w 2.0 1.0 (format "fill='%s'" accent))
                 (gossip-blobs--svg-text at up s bg t)))))))

(defvar gossip-blobs--discs nil "Where each blob is, while drawing: (X Y RADIUS).")

(defun gossip-blobs--free-p (x y w h)
  "Whether no blob is in the box at X, Y, W by H, all of which is in the picture."
  (and (>= x 0) (>= y 0) (<= (+ x w) (gossip-tank--w gossip-blobs--tank)) (<= (+ y h) (gossip-tank--h gossip-blobs--tank))
       (cl-loop for (bx by far) in gossip-blobs--discs
                for dx = (- bx (max x (min bx (+ x w)))) for dy = (- by (max y (min by (+ y h))))
                always (> (+ (* dx dx) (* dy dy)) (* far far)))))

(defun gossip-blobs--title (area)
  "What is written on the outline of AREA, a group."
  (let* ((name (gossip-area--group area)) (room (floor (- (gossip-area--w area) 6)))
         (only (plist-get (seq-find (lambda (g) (equal (plist-get g :name) name)) gossip-blobs--groups) :only))
         (full (concat name (if only ", only among themselves" ""))))
    (if (<= (string-width full) room) full (truncate-string-to-width name room nil nil "…"))))

(defun gossip-blobs--svg-area (area)
  "What is behind those who live in AREA."
  (let* ((x (gossip-area--x area)) (y (gossip-area--y area)) (w (gossip-area--w area)) (h (gossip-area--h area))
         (name (gossip-area--group area)) (dim (gossip-ui--colour 'gossip-dim-face)) (bg (gossip-ui--colour 'default t)))
    (if (not name)
        (let* ((label (if (gossip-area--here area) "This computer" "Elsewhere")) (wide (float (length label)))
               (at (if (gossip-area--here area) (+ x 2) (- (+ x w) wide 1))))
          ;; Not half of it, if somebody is in the way.
          (if (gossip-blobs--free-p at y wide 1.8) (gossip-blobs--svg-text at (+ y 0.9) label dim nil "start") ""))
      (let* ((group (seq-find (lambda (g) (equal (plist-get g :name) name)) gossip-blobs--groups))
             (all (cl-every (lambda (id) (or (member id (gossip-tank--chosen gossip-blobs--tank))
                                             (not (gossip-tank--find gossip-blobs--tank id))))
                            (plist-get group :members)))
             (ink (if all (gossip-ui--colour 'gossip-accent-face) dim)) (title (gossip-blobs--title area)))
        (concat (gossip-blobs--svg-box (+ x 0.5) (+ y 0.9) (- w 1) (- h 1.4) 1.2
                                       (format "fill='none' stroke='%s' stroke-width='%s'%s" ink (gossip-blobs--n 0.16)
                                               (if (plist-get group :only) "" " stroke-dasharray='40 50'")))
                (gossip-blobs--svg-box (+ x 2) y (+ 2 (string-width title)) 1.8 0 (format "fill='%s'" bg))
                (gossip-blobs--svg-text (+ x 3) (+ y 0.9) title (if all ink (gossip-ui--colour 'default)) t "start"))))))

(defconst gossip-blobs--places
  (cl-loop for columns in '(66 40 24)
           append (cl-loop for shift in '(0.0 -0.25 0.25 -0.45 0.45)
                           append (list (list columns 'above shift) (list columns 'below shift)))
           append (list (list columns 'right) (list columns 'left)))
  "Where words may be: cut to so many columns, on which side, and how far aside.")

(defun gossip-blobs--svg-words (now)
  "What was just said, at NOW, next to those who talk but never on anybody."
  (if-let* (((and gossip-blobs--said (< (- now (cdr gossip-blobs--said)) gossip-blobs--words-last)))
            (m (car gossip-blobs--said))
            (all (seq-find (lambda (all) (memq m all)) (gossip-blobs--said-last gossip-blobs--kept)))
            (ids (append (mapcar #'gossip-ui--from all) (mapcar #'gossip-ui--to all)))
            (who (cl-loop for b across (gossip-tank--blobs gossip-blobs--tank) for disc in gossip-blobs--discs
                          when (member (gossip-blob--id b) ids) collect disc)))
      (let* ((say (gossip-blobs--words m))
             (mean (lambda (n) (/ (apply #'+ (mapcar (lambda (d) (nth n d)) who)) (length who))))
             (start (lambda (n) (apply #'min (mapcar (lambda (d) (- (nth n d) (nth 2 d))) who))))
             (end (lambda (n) (apply #'max (mapcar (lambda (d) (+ (nth n d) (nth 2 d))) who))))
             (box (lambda (place)
                    (pcase-let* ((`(,columns ,side ,shift) place)
                                 (cut (truncate-string-to-width say columns nil nil "…")) (wide (+ 3.0 (string-width cut)))
                                 (x (pcase side ('right (+ (funcall end 0) 0.4)) ('left (- (funcall start 0) wide 0.4))
                                           (_ (max 0.3 (min (- (gossip-tank--w gossip-blobs--tank) wide 0.3)
                                                            (+ (funcall mean 0) (* wide (- shift 0.5))))))))
                                 (y (pcase side ('above (- (funcall start 1) 3.4)) ('below (+ (funcall end 1) 0.4))
                                           (_ (- (funcall mean 1) 1.5)))))
                      (when (gossip-blobs--free-p x y wide 3.0) (list x y wide cut)))))
             ;; Where they were, while that is possible: they don't jump about.
             (place (seq-find box (cons (or gossip-blobs--place (car gossip-blobs--places)) gossip-blobs--places)))
             (you (equal (gossip-ui--to m) gossip--node-id)) (accent (gossip-ui--colour 'gossip-accent-face)))
        (setq gossip-blobs--place place)
        (pcase (and place (funcall box place))
          (`(,x ,y ,wide ,cut)
           (concat (gossip-blobs--svg-box x y wide 3.0 1.4
                                          (format "fill='%s' stroke='%s' stroke-width='%s'" (gossip-ui--colour 'default t)
                                                  (cond (you accent) ((gossip-ui--mine-p m) (gossip-ui--colour 'default))
                                                        (t (gossip-ui--tint (gossip-ui--from m))))
                                                  (gossip-blobs--n 0.2)))
                   (gossip-blobs--svg-text (+ x (/ wide 2)) (+ y 1.5) cut (if you accent (gossip-ui--colour 'default)))))
          (_ "")))
    ""))

(defun gossip-blobs--svg (z)
  "Everyone as an SVG picture, with Z pixels for one unit."
  ;; Not on the svg itself: there Emacs has its own idea of the text.
  (let* ((gossip-blobs--f (* 10.0 z)) (tank gossip-blobs--tank) (w (gossip-tank--w tank)) (h (gossip-tank--h tank))
         (gossip-blobs--discs (mapcar (lambda (b) (list (gossip-blob--x b) (gossip-blob--y b) (+ 0.3 (gossip-blob--reach b))))
                                      (gossip-tank--blobs tank)))
         (now (float-time)) (areas (gossip-tank--areas tank)) (dim (gossip-ui--colour 'gossip-dim-face)))
    (encode-coding-string
     (concat
      (format "<svg xmlns='http://www.w3.org/2000/svg' width='%d' height='%d' viewBox='0 0 %s %s'>\
<g font-family='%s' font-size='%d'>"
              (round (* z w)) (round (* z h)) (gossip-blobs--n w) (gossip-blobs--n h)
              (gossip-blobs--xml (string-replace "'" "" (format "%s, monospace" (face-attribute 'default :family))))
              (round (* 10 (or (ignore-errors (aref (font-info (face-font 'default)) 2)) (* 1.6 z)))))
      ;; Between here and elsewhere, if nothing else is.
      (if (and (= (length areas) 2) (not (seq-some #'gossip-area--group areas)))
          (let* ((b (cadr areas)) (x (gossip-area--x b)) (y (gossip-area--y b)))
            (format "<path stroke='%s' stroke-width='10' stroke-dasharray='10 50' opacity='.7' d='M%s %sL%s %s'/>" dim
                    (gossip-blobs--n x) (gossip-blobs--n y) (gossip-blobs--n (if (> x 0) x w)) (gossip-blobs--n (if (> x 0) h y))))
        "")
      (mapconcat #'gossip-blobs--svg-area areas "")
      (if (gossip-blobs--files-p) (gossip-transfers--svg-pieces now) "")
      (mapconcat (lambda (b) (gossip-blobs--svg-blob b now)) (gossip-tank--blobs tank) "")
      (gossip-blobs--svg-words now)
      (if (cdr gossip-blobs--loop)
          (format "<path fill='none' stroke='%s' stroke-width='%s' stroke-dasharray='60 40' d='M%s'/>"
                  (gossip-ui--colour 'gossip-accent-face) (gossip-blobs--n 0.25)
                  (mapconcat (lambda (p) (concat (gossip-blobs--n (car p)) " " (gossip-blobs--n (cdr p)))) gossip-blobs--loop "L"))
        "")
      (if (> gossip-blobs--more 0)
          (gossip-blobs--svg-text (- w 1) (- h 1) (format "and %d more" gossip-blobs--more) dim nil "end")
        "")
      "</g></svg>")
     'utf-8)))

;; By hand

(defun gossip-blobs--choose (ids)
  "Choose IDS, those of them who are there, and nobody else."
  (gossip-tank--choose gossip-blobs--tank
                       (seq-filter (lambda (id) (and (not (equal id gossip--node-id)) (gossip-tank--find gossip-blobs--tank id))) ids)
                       (float-time))
  (gossip-blobs--draw)
  (gossip-blobs--go))

(defun gossip-blobs--others ()
  "The ids of all who are shown but you."
  (remove gossip--node-id (mapcar #'gossip-blob--id (gossip-tank--blobs gossip-blobs--tank))))

(defun gossip-blobs--move (by)
  "Go BY one further round everyone."
  (let* ((all (or (gossip-blobs--others) (user-error "Nobody is here yet")))
         (i (seq-position all gossip-blobs--at)))
    (setq gossip-blobs--at (nth (if i (mod (+ i by) (length all)) (if (> by 0) 0 (1- (length all)))) all))
    (gossip-blobs--draw)))

(defun gossip-blobs-next ()
  "Go to the next one."
  (interactive nil gossip-everyone-mode)
  (gossip-blobs--move 1))

(defun gossip-blobs-previous ()
  "Go to the previous one."
  (interactive nil gossip-everyone-mode)
  (gossip-blobs--move -1))

(defun gossip-blobs-choose ()
  "Choose the one the keys are on, or let go of them."
  (interactive nil gossip-everyone-mode)
  (gossip-blobs--toggle (or gossip-blobs--at (user-error "Go to someone first, with ← or →"))))

(defun gossip-blobs--toggle (id)
  "Choose whoever has ID, too, or let go of them."
  (let ((chosen (gossip-tank--chosen gossip-blobs--tank)))
    (gossip-blobs--choose (if (member id chosen) (remove id chosen) (append chosen (list id))))))

(defun gossip-blobs-choose-all ()
  "Choose everyone, or nobody if everyone is."
  (interactive nil gossip-everyone-mode)
  (let ((all (gossip-blobs--others)))
    (gossip-blobs--choose (and (< (length (gossip-tank--chosen gossip-blobs--tank)) (length all)) all))))

(defun gossip-blobs-quit ()
  "Let go of those who are chosen, or leave the page."
  (interactive nil gossip-everyone-mode)
  (if (gossip-tank--chosen gossip-blobs--tank)
      (gossip-blobs--choose nil)
    (quit-window)))

(defun gossip-blobs-enter ()
  "Write to those who are chosen, or else open the one the keys are on."
  (interactive nil gossip-everyone-mode)
  (let ((to (gossip-tank--chosen gossip-blobs--tank)))
    (cond (to (gossip-blobs--write-to to (read-string (format "To %s: " (gossip-blobs--names to)) gossip-blobs--draft)))
          (gossip-blobs--at (gossip-ui--open gossip-blobs--at))
          (t (user-error "Choose someone first")))))

(defun gossip-blobs--write-to (to text)
  "Send TEXT to each of TO; they aren't told about each other."
  (setq gossip-blobs--draft (string-trim text))
  (if (string-empty-p gossip-blobs--draft)
      (message "Nothing written yet")
    (gossip-ensure)
    (unless (gossip--live-p)
      (user-error "Not connected right now; RET has your message again"))
    (let ((text gossip-blobs--draft) (buffer (current-buffer)) (now (float-time)))
      (setq gossip-blobs--draft ""
            gossip-blobs--told (mapcar (lambda (id) (cons id (cons (gossip-tank--hold gossip-blobs--tank) now))) to))
      (gossip-blobs--choose nil)
      (dolist (id to)
        (gossip-ui--ask 'msg/send (list :to id :kind "chat" :body text) #'ignore
                        (lambda (err)
                          (message "gossip: %s was not told: %s" (gossip-ui--called id id) (plist-get err :message))
                          (if (buffer-live-p buffer)
                              (with-current-buffer buffer (gossip-blobs--not-told id text))
                            (gossip-blobs--put-by id text))))))))

(defun gossip-blobs--put-by (id text)
  "Let TEXT wait on the page of whoever has ID."
  (with-current-buffer (gossip--chat-buffer id (gossip-ui--called id id))
    (gossip-ui--give-back text)))

(defun gossip-blobs--not-told (id text)
  "Whoever has ID did not get TEXT.
Choose them again, with the words, unless something else was begun."
  (let ((chosen (gossip-tank--chosen gossip-blobs--tank)))
    (if (not (and (gossip-tank--find gossip-blobs--tank id)
                  (or (equal gossip-blobs--draft text) (and (null chosen) (string-empty-p gossip-blobs--draft)))))
        (gossip-blobs--put-by id text)
      (setq gossip-blobs--draft text)
      (unless (member id chosen) (gossip-blobs--toggle id)))))

;; Groups, labels and colours

(defun gossip-blobs--group-of (id)
  "The group that whoever has ID is in."
  (seq-find (lambda (g) (member id (plist-get g :members))) gossip-blobs--groups))

(defun gossip-blobs--meant ()
  "The ids of those who are chosen, or else the one the keys are on."
  (or (gossip-tank--chosen gossip-blobs--tank) (and gossip-blobs--at (list gossip-blobs--at))
      (user-error "Choose someone first")))

(defun gossip-blobs--set-group (name &rest change)
  "Make CHANGE to the group NAME."
  (gossip-ui--ask 'group/set (append (list :name name) change) #'ignore))

(defun gossip-blobs-group ()
  "Put those who are chosen into a group, or change the one they are in."
  (interactive nil gossip-everyone-mode)
  (let* ((ids (gossip-blobs--meant)) (group (gossip-blobs--group-of (car ids))))
    (if (and group (seq-every-p (lambda (id) (member id (plist-get group :members))) ids))
        (gossip-blobs--change-group group ids)
      (let* ((name (string-trim (completing-read (format "Group for %s: " (gossip-blobs--names ids))
                                                 (mapcar (lambda (g) (plist-get g :name)) gossip-blobs--groups))))
             (old (seq-find (lambda (g) (string= (downcase (plist-get g :name)) (downcase name))) gossip-blobs--groups)))
        (unless (string-empty-p name)
          (let ((said (gossip-blobs--bound (or (plist-get old :name) name) old ids)))
            (gossip-blobs--set-group (or (plist-get old :name) name)
                                     :members (vconcat (seq-uniq (append (plist-get old :members) ids))))
            (gossip-blobs--choose nil)
            (when said (message "%s" said))))))))

(defun gossip-blobs--bound (name group ids)
  "Whom it limits or frees that IDS join GROUP, called NAME, or nil.
Everybody is in one group at most.  GROUP is nil if it is new."
  (let* ((only (plist-get group :only))
         (who (seq-filter (lambda (id)
                            (and (gossip-ui--ours-p id) (not (member id (plist-get group :members)))
                                 (or only (plist-get (gossip-blobs--group-of id) :only))))
                          ids)))
    (when who
      (if only (format "%s now %s only to others in %s, and to you" (gossip-blobs--names who) (if (cdr who) "talk" "talks") name)
        (format "%s can talk to everyone again" (gossip-blobs--names who))))))

(defun gossip-blobs--change-group (group ids)
  "Ask what to do with GROUP, or with IDS, who are in it."
  (let* ((name (plist-get group :name)) (only (plist-get group :only)) (members (plist-get group :members))
         (here (seq-filter #'gossip-ui--person members)) (ours (seq-filter #'gossip-ui--ours-p here))
         (take (format "Take %s out" (gossip-blobs--names ids)))
         ;; It can only hold agents of ours.
         (hold (and (or only ours) (format "Only among themselves (%s)" (if only "on" "off"))))
         (does (completing-read (format "%s: " name)
                                (delq nil (list "Write to all of them" hold "Another name" (and (< (length ids) (length here)) take) "Break up"))
                                nil t)))
    (cond ((equal does "Write to all of them") (gossip-blobs--choose here))
          ((and hold (equal does hold))
           (gossip-blobs--set-group name :only (if only :json-false t))
           (message (if only "The agents in %s can talk to everyone again"
                      "Your agents in %s now talk only to others in it, and to you")
                    name))
          ((equal does "Another name")
           (let ((new (string-trim (read-string (format "Another name for %s: " name) name))))
             (unless (string-empty-p new) (gossip-blobs--set-group name :rename new))))
          ((equal does take)
           (gossip-blobs--set-group name :members (vconcat (seq-difference members ids)))
           (when (and only (seq-some #'gossip-ui--ours-p ids))
             (message "%s left %s, and can talk to everyone again" (gossip-blobs--names ids) name)))
          ((equal does "Break up")
           (gossip-blobs--set-group name :members [])
           (when only (message "%s is broken up; its agents can talk to everyone again" name))))))

(defun gossip-blobs-label ()
  "Give the one who is chosen a label, shown here instead of their name."
  (interactive nil gossip-everyone-mode)
  (let ((ids (gossip-blobs--meant)))
    (when (cdr ids) (user-error "Everyone needs their own label: choose one of them"))
    (let ((gossip--chat-peer-id (car ids)))
      (call-interactively #'gossip-label))))

(defun gossip-blobs-colour ()
  "Choose a colour for those who are chosen."
  (interactive nil gossip-everyone-mode)
  (let ((ids (gossip-blobs--meant)))
    (gossip-colour (mapcar #'gossip-ui--person ids) (gossip-ui--read-colour (gossip-blobs--names ids)))))

;; With the mouse

(defun gossip-blobs--press (x y)
  "The mouse button goes down at X, Y."
  (setq gossip-blobs--loop nil)
  (let ((b (gossip-tank--under gossip-blobs--tank x y))
        (group (seq-find (lambda (a) (and (gossip-area--group a) (<= (gossip-area--y a) y (+ (gossip-area--y a) 1.8))
                                          (<= (+ 2 (gossip-area--x a)) x (+ 4 (gossip-area--x a) (string-width (gossip-blobs--title a))))))
                         (gossip-tank--areas gossip-blobs--tank))))
    (setq gossip-blobs--hand (cond (b (list (gossip-blob--id b) x y nil))
                                   (group (list 'group (gossip-area--group group)))
                                   (t (push (cons x y) gossip-blobs--loop) 'loop)))))

(defun gossip-blobs--drag (x y)
  "The mouse moves to X, Y with its button down."
  (cl-flet ((far (from-x from-y) (gossip-tank--long (- x from-x) (- y from-y))))
    (pcase gossip-blobs--hand
      ('loop (when (> (far (caar gossip-blobs--loop) (cdar gossip-blobs--loop)) 0.8)
               (push (cons x y) gossip-blobs--loop)))
      (`(,(and id (pred stringp)) ,from-x ,from-y ,moved)
       (when (or moved (> (far from-x from-y) 1.5))
         (setf (nth 3 gossip-blobs--hand) t)
         ;; The others come along.
         (if (member id (gossip-tank--chosen gossip-blobs--tank))
             (gossip-tank--pull gossip-blobs--tank x y (float-time))
           (gossip-tank--hang gossip-blobs--tank (list id x y) (float-time)))))))
  (gossip-blobs--go))

(defun gossip-blobs--release (twice)
  "The mouse button goes up; TWICE if that was a double click."
  (let ((hand gossip-blobs--hand) (loop gossip-blobs--loop))
    (setq gossip-blobs--hand nil gossip-blobs--loop nil)
    (when (gossip-tank--grab gossip-blobs--tank)
      (gossip-tank--hang gossip-blobs--tank nil (float-time)))
    (pcase hand
      ('loop (gossip-blobs--choose (and (nthcdr 2 loop) (gossip-tank--within gossip-blobs--tank loop))))
      (`(group ,name)
       (gossip-blobs--choose (plist-get (seq-find (lambda (g) (equal (plist-get g :name) name)) gossip-blobs--groups) :members)))
      (`(,(and id (guard (not (equal id gossip--node-id)))) ,_ ,_ nil)
       (setq gossip-blobs--at id)
       ;; The first click of the two chose them, or let go.
       (gossip-blobs--toggle id)
       (when twice (gossip-ui--open id)))
      (_ (gossip-blobs--go)))))

(defun gossip-blobs-mouse (event)
  "Choose with the mouse, whose button went down with EVENT.
A click chooses one, a loop those inside it, and dragging one who is chosen
brings the others along.  A double click opens what they say."
  (interactive "e" gossip-everyone-mode)
  (let* ((start (event-start event)) (window (posn-window start)))
    (select-window window)
    (when-let* ((space (gossip-blobs--space)) (z (nth 2 space))
                (in (posn-object-x-y start)) (at (posn-x-y start)))
      (let ((left (- (car at) (car in))) (top (- (cdr at) (cdr in))) next)
        (gossip-blobs--press (/ (car in) z) (/ (cdr in) z))
        (track-mouse
          (while (memq (car-safe (setq next (read-event))) '(mouse-movement switch-frame focus-in focus-out help-echo))
            (when-let* (((eq (car next) 'mouse-movement)) (posn (event-start next))
                        ((eq (posn-window posn) window)) ((not (posn-area posn))) (at (posn-x-y posn)))
              (gossip-blobs--drag (/ (- (car at) left) z) (/ (- (cdr at) top) z)))))
        (gossip-blobs--release (> (event-click-count event) 1))))))

(provide 'gossip-blobs)
;;; gossip-blobs.el ends here
